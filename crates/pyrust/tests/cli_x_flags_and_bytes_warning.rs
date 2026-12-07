//! End-to-end CLI integration tests for `-X faulthandler` / `PYTHONFAULTHANDLER`,
//! `-X tracemalloc[=N]` / `PYTHONTRACEMALLOC`, `-X importtime` / `PYTHONPROFILEIMPORTTIME`,
//! `-X no_debug_ranges` / `PYTHONNODEBUGRANGES`, `-R`, and `-b` / `-bb`
//! `BytesWarning` comparisons (issue #3955), cross-checked against CPython 3.12.

use std::env;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

const PYTHON_ENV_VARS_TO_CLEAR: &[&str] = &[
    "PYTHONFAULTHANDLER",
    "PYTHONTRACEMALLOC",
    "PYTHONPROFILEIMPORTTIME",
    "PYTHONNODEBUGRANGES",
    "PYTHONHASHSEED",
    "PYTHONWARNINGS",
    "PYTHONDEVMODE",
    "PYTHONPATH",
];

fn pyrust_bin() -> PathBuf {
    PathBuf::from(
        env::var("CARGO_BIN_EXE_pyrust")
            .expect("CARGO_BIN_EXE_pyrust is not set; run with cargo test"),
    )
}

fn cpython312_bin() -> Option<PathBuf> {
    static CACHED: OnceLock<Option<PathBuf>> = OnceLock::new();
    CACHED
        .get_or_init(|| {
            let mut candidates: Vec<PathBuf> = Vec::new();
            if let Some(p) = env::var_os("PYRUST_PYTHON") {
                candidates.push(PathBuf::from(p));
            }
            if cfg!(windows) {
                candidates.push(PathBuf::from("python3.12"));
                candidates.push(PathBuf::from("python"));
            } else {
                candidates.push(PathBuf::from("python3.12"));
                candidates.push(PathBuf::from("python3"));
            }
            for cand in candidates {
                if let Ok(out) = Command::new(&cand).arg("--version").output()
                    && out.status.success()
                {
                    let ver = String::from_utf8_lossy(&out.stdout);
                    if ver.starts_with("Python 3.12.") {
                        return Some(cand);
                    }
                }
            }
            None
        })
        .clone()
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let mut path = env::temp_dir();
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        path.push(format!("pyrust_u43_{tag}_{}_{}", std::process::id(), n));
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
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn run_bin_with_env(
    bin: &Path,
    cwd: Option<&Path>,
    args: &[&str],
    envs: &[(&str, &str)],
) -> Output {
    let mut cmd = Command::new(bin);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    for key in PYTHON_ENV_VARS_TO_CLEAR {
        cmd.env_remove(key);
    }
    for (k, v) in envs {
        cmd.env(k, v);
    }
    cmd.args(args).output().expect("spawn interpreter")
}

fn stdout_str(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n")
}

fn stderr_str(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).replace("\r\n", "\n")
}

type CliOkCase<'a> = (&'a str, &'a [&'a str], &'a [(&'a str, &'a str)], &'a str);
type CliErrCase<'a> = (&'a str, &'a [&'a str], &'a [(&'a str, &'a str)]);

fn for_each_interpreter(mut check: impl FnMut(&str, &Path)) {
    check("pyrust", &pyrust_bin());
    if let Some(py) = cpython312_bin() {
        check("cpython3.12", &py);
    }
}

// ── 1. -X faulthandler / PYTHONFAULTHANDLER ──────────────────────────────────

#[test]
fn faulthandler_x_option_env_var_and_isolation() {
    let probe =
        "import faulthandler, sys; print(faulthandler.is_enabled(), 'faulthandler' in sys.modules)";
    let cases: &[CliOkCase<'_>] = &[
        ("default", &["-c", probe], &[], "False True\n"),
        (
            "-X faulthandler",
            &["-X", "faulthandler", "-c", probe],
            &[],
            "True True\n",
        ),
        (
            "PYTHONFAULTHANDLER=1",
            &["-c", probe],
            &[("PYTHONFAULTHANDLER", "1")],
            "True True\n",
        ),
        (
            "PYTHONFAULTHANDLER=0",
            &["-c", probe],
            &[("PYTHONFAULTHANDLER", "0")],
            "True True\n",
        ),
        (
            "PYTHONFAULTHANDLER empty",
            &["-c", probe],
            &[("PYTHONFAULTHANDLER", "")],
            "False True\n",
        ),
        (
            "-E ignores PYTHONFAULTHANDLER",
            &["-E", "-c", probe],
            &[("PYTHONFAULTHANDLER", "1")],
            "False True\n",
        ),
        (
            "-I ignores PYTHONFAULTHANDLER",
            &["-I", "-c", probe],
            &[("PYTHONFAULTHANDLER", "1")],
            "False True\n",
        ),
        (
            "-E with explicit -X faulthandler",
            &["-E", "-X", "faulthandler", "-c", probe],
            &[],
            "True True\n",
        ),
    ];

    for_each_interpreter(|label, bin| {
        for &(name, args, envs, expected) in cases {
            let out = run_bin_with_env(bin, None, args, envs);
            assert!(
                out.status.success(),
                "{label} ({name}) failed: {}",
                stderr_str(&out)
            );
            assert_eq!(stdout_str(&out), expected, "{label} ({name})");
        }
        // Check pre-import presence in sys.modules under -X faulthandler.
        let out = run_bin_with_env(
            bin,
            None,
            &[
                "-X",
                "faulthandler",
                "-c",
                "import sys; print('faulthandler' in sys.modules, sys._xoptions.get('faulthandler'))",
            ],
            &[],
        );
        assert!(out.status.success(), "{label}: {}", stderr_str(&out));
        assert_eq!(stdout_str(&out), "True True\n", "{label}");
    });
}

// ── 2. -X tracemalloc[=N] / PYTHONTRACEMALLOC ────────────────────────────────

#[test]
fn tracemalloc_x_option_env_var_validation_and_isolation() {
    let probe =
        "import tracemalloc; print(tracemalloc.is_tracing(), tracemalloc.get_traceback_limit())";
    let ok_cases: &[CliOkCase<'_>] = &[
        ("default", &["-c", probe], &[], "False 1\n"),
        (
            "-X tracemalloc",
            &["-X", "tracemalloc", "-c", probe],
            &[],
            "True 1\n",
        ),
        (
            "-X tracemalloc=3",
            &["-X", "tracemalloc=3", "-c", probe],
            &[],
            "True 3\n",
        ),
        (
            "-X tracemalloc=0",
            &["-X", "tracemalloc=0", "-c", probe],
            &[],
            "False 1\n",
        ),
        (
            "-X tracemalloc=",
            &["-X", "tracemalloc=", "-c", probe],
            &[],
            "False 1\n",
        ),
        (
            "-X tracemalloc= overrides env=5",
            &["-X", "tracemalloc=", "-c", probe],
            &[("PYTHONTRACEMALLOC", "5")],
            "False 1\n",
        ),
        (
            "PYTHONTRACEMALLOC=5",
            &["-c", probe],
            &[("PYTHONTRACEMALLOC", "5")],
            "True 5\n",
        ),
        (
            "PYTHONTRACEMALLOC=0",
            &["-c", probe],
            &[("PYTHONTRACEMALLOC", "0")],
            "False 1\n",
        ),
        (
            "PYTHONTRACEMALLOC empty",
            &["-c", probe],
            &[("PYTHONTRACEMALLOC", "")],
            "False 1\n",
        ),
        (
            "-E ignores PYTHONTRACEMALLOC=5",
            &["-E", "-c", probe],
            &[("PYTHONTRACEMALLOC", "5")],
            "False 1\n",
        ),
        (
            "-I ignores PYTHONTRACEMALLOC=5",
            &["-I", "-c", probe],
            &[("PYTHONTRACEMALLOC", "5")],
            "False 1\n",
        ),
        (
            "-E ignores invalid PYTHONTRACEMALLOC=abc",
            &["-E", "-c", probe],
            &[("PYTHONTRACEMALLOC", "abc")],
            "False 1\n",
        ),
        (
            "-X tracemalloc=2 overrides env=5",
            &["-X", "tracemalloc=2", "-c", probe],
            &[("PYTHONTRACEMALLOC", "5")],
            "True 2\n",
        ),
        (
            "-X tracemalloc=0 overrides env=5",
            &["-X", "tracemalloc=0", "-c", probe],
            &[("PYTHONTRACEMALLOC", "5")],
            "False 1\n",
        ),
        (
            "-X tracemalloc overrides env=5 to 1",
            &["-X", "tracemalloc", "-c", probe],
            &[("PYTHONTRACEMALLOC", "5")],
            "True 1\n",
        ),
    ];

    let err_cases: &[CliErrCase<'_>] = &[
        (
            "-X tracemalloc=-1",
            &["-X", "tracemalloc=-1", "-c", "pass"],
            &[],
        ),
        (
            "-X tracemalloc=abc",
            &["-X", "tracemalloc=abc", "-c", "pass"],
            &[],
        ),
        (
            "PYTHONTRACEMALLOC=abc",
            &["-c", "pass"],
            &[("PYTHONTRACEMALLOC", "abc")],
        ),
        (
            "PYTHONTRACEMALLOC=-2",
            &["-c", "pass"],
            &[("PYTHONTRACEMALLOC", "-2")],
        ),
    ];

    for_each_interpreter(|label, bin| {
        for &(name, args, envs, expected) in ok_cases {
            let out = run_bin_with_env(bin, None, args, envs);
            assert!(
                out.status.success(),
                "{label} ({name}) failed: {}",
                stderr_str(&out)
            );
            assert_eq!(stdout_str(&out), expected, "{label} ({name})");
        }
        for &(name, args, envs) in err_cases {
            let out = run_bin_with_env(bin, None, args, envs);
            assert_eq!(
                out.status.code(),
                Some(1),
                "{label} ({name}) expected rc 1, stderr: {}",
                stderr_str(&out)
            );
            assert!(
                stderr_str(&out).contains("invalid number of frames"),
                "{label} ({name}) stderr: {}",
                stderr_str(&out)
            );
        }
    });
}

// ── 3. -X importtime / PYTHONPROFILEIMPORTTIME ───────────────────────────────

fn parse_importtime_row(line: &str) -> Option<(u64, u64, usize, &str)> {
    let rest = line.strip_prefix("import time: ")?;
    let mut parts = rest.splitn(3, " | ");
    let self_us: u64 = parts.next()?.trim().parse().ok()?;
    let cum_us: u64 = parts.next()?.trim().parse().ok()?;
    let pkg_field = parts.next()?;
    let trimmed = pkg_field.trim_start_matches(' ');
    let indent = pkg_field.len() - trimmed.len();
    Some((self_us, cum_us, indent, trimmed))
}

#[test]
fn importtime_x_option_env_var_nesting_and_isolation() {
    let dir = TempDir::new("importtime");
    dir.write("u43_inner.py", "VAL = 7\n");
    dir.write(
        "u43_outer.py",
        "import u43_inner\nTOTAL = u43_inner.VAL + 1\n",
    );

    let script = "import u43_outer; import u43_outer; print(u43_outer.TOTAL)";

    for_each_interpreter(|label, bin| {
        // -X importtime prints header + nested rows (inner indented deeper & before outer),
        // and repeated import of u43_outer prints only once.
        let out = run_bin_with_env(
            bin,
            Some(dir.path()),
            &["-X", "importtime", "-c", script],
            &[],
        );
        assert!(out.status.success(), "{label}: {}", stderr_str(&out));
        assert_eq!(stdout_str(&out), "8\n", "{label}");
        let err = stderr_str(&out);
        assert!(
            err.contains("import time: self [us] | cumulative | imported package"),
            "{label}: missing header in stderr:\n{err}"
        );
        let rows: Vec<(u64, u64, usize, &str)> =
            err.lines().filter_map(parse_importtime_row).collect();
        let inner_idx = rows
            .iter()
            .position(|r| r.3 == "u43_inner")
            .unwrap_or_else(|| panic!("{label}: missing u43_inner in:\n{err}"));
        let outer_indices: Vec<usize> = rows
            .iter()
            .enumerate()
            .filter_map(|(idx, r)| (r.3 == "u43_outer").then_some(idx))
            .collect();
        assert_eq!(
            outer_indices.len(),
            1,
            "{label}: repeated import should emit u43_outer once:\n{err}"
        );
        let outer_idx = outer_indices[0];
        assert!(
            inner_idx < outer_idx,
            "{label}: child u43_inner must be reported before parent u43_outer:\n{err}"
        );
        assert_eq!(
            rows[inner_idx].2,
            rows[outer_idx].2 + 2,
            "{label}: child indent must be parent indent + 2:\n{err}"
        );
        assert!(
            rows[outer_idx].0 <= rows[outer_idx].1,
            "{label}: self_us must be <= cumulative:\n{err}"
        );

        // PYTHONPROFILEIMPORTTIME=1 and =0 enable; empty, -E, and -I disable.
        for val in ["1", "0"] {
            let env_out = run_bin_with_env(
                bin,
                Some(dir.path()),
                &["-c", "import u43_inner"],
                &[("PYTHONPROFILEIMPORTTIME", val)],
            );
            assert!(env_out.status.success(), "{label} (env={val})");
            assert!(
                stderr_str(&env_out)
                    .contains("import time: self [us] | cumulative | imported package"),
                "{label} (env={val}): missing header:\n{}",
                stderr_str(&env_out)
            );
            assert!(
                stderr_str(&env_out).contains("u43_inner"),
                "{label} (env={val}): missing u43_inner:\n{}",
                stderr_str(&env_out)
            );
        }

        for &(name, args, envs) in &[
            (
                "empty env",
                &["-c", "import u43_inner"][..],
                &[("PYTHONPROFILEIMPORTTIME", "")][..],
            ),
            (
                "-E ignores env",
                &["-E", "-c", "import u43_inner"][..],
                &[("PYTHONPROFILEIMPORTTIME", "1")][..],
            ),
            (
                "-I ignores env",
                &["-I", "-c", "import math"][..],
                &[("PYTHONPROFILEIMPORTTIME", "1")][..],
            ),
        ] {
            let quiet = run_bin_with_env(bin, Some(dir.path()), args, envs);
            assert!(quiet.status.success(), "{label} ({name})");
            assert!(
                !stderr_str(&quiet).contains("import time:"),
                "{label} ({name}): unexpected importtime output:\n{}",
                stderr_str(&quiet)
            );
        }

        // -E with explicit -X importtime still enables it.
        let explicit = run_bin_with_env(
            bin,
            Some(dir.path()),
            &["-E", "-X", "importtime", "-c", "import u43_inner"],
            &[],
        );
        assert!(explicit.status.success(), "{label} (-E -X importtime)");
        assert!(
            stderr_str(&explicit).contains("u43_inner"),
            "{label} (-E -X importtime):\n{}",
            stderr_str(&explicit)
        );
    });
}

// ── 4. -X no_debug_ranges / PYTHONNODEBUGRANGES ──────────────────────────────

fn has_caret_underline_line(stderr: &str) -> bool {
    stderr.lines().any(|line| {
        let trimmed = line.trim();
        !trimmed.is_empty() && trimmed.chars().all(|c| c == '~' || c == '^')
    })
}

#[test]
fn no_debug_ranges_x_option_env_var_and_isolation() {
    let dir = TempDir::new("no_debug_ranges");
    let crash = dir.write("crash.py", "def f():\n    return (1 + 2) / (3 - 3)\nf()\n");
    let tb_mod = dir.write(
        "tb_mod.py",
        "import traceback\ndef f():\n    return (1 + 2) / (3 - 3)\ntry:\n    f()\nexcept ZeroDivisionError:\n    traceback.print_exc()\n",
    );

    let crash_s = crash.to_str().unwrap();
    let tb_mod_s = tb_mod.to_str().unwrap();

    for_each_interpreter(|label, bin| {
        // Default renders caret line.
        let default_out = run_bin_with_env(bin, None, &[crash_s], &[]);
        assert!(!default_out.status.success(), "{label} default");
        assert!(
            has_caret_underline_line(&stderr_str(&default_out)),
            "{label} default should have caret line:\n{}",
            stderr_str(&default_out)
        );

        // -X no_debug_ranges, PYTHONNODEBUGRANGES=1, PYTHONNODEBUGRANGES=0, -E -X no_debug_ranges omit carets.
        for &(name, args, envs) in &[
            (
                "-X no_debug_ranges",
                &["-X", "no_debug_ranges", crash_s][..],
                &[][..],
            ),
            (
                "PYTHONNODEBUGRANGES=1",
                &[crash_s][..],
                &[("PYTHONNODEBUGRANGES", "1")][..],
            ),
            (
                "PYTHONNODEBUGRANGES=0",
                &[crash_s][..],
                &[("PYTHONNODEBUGRANGES", "0")][..],
            ),
            (
                "-E -X no_debug_ranges",
                &["-E", "-X", "no_debug_ranges", crash_s][..],
                &[][..],
            ),
        ] {
            let out = run_bin_with_env(bin, None, args, envs);
            assert!(!out.status.success(), "{label} ({name})");
            let err = stderr_str(&out);
            assert!(
                err.contains("return (1 + 2) / (3 - 3)") && err.contains("ZeroDivisionError"),
                "{label} ({name}) missing expected traceback lines:\n{err}"
            );
            assert!(
                !has_caret_underline_line(&err),
                "{label} ({name}) should suppress caret line:\n{err}"
            );
        }

        // Empty env, -E, and -I keep caret lines.
        for &(name, args, envs) in &[
            (
                "PYTHONNODEBUGRANGES empty",
                &[crash_s][..],
                &[("PYTHONNODEBUGRANGES", "")][..],
            ),
            (
                "-E ignores PYTHONNODEBUGRANGES",
                &["-E", crash_s][..],
                &[("PYTHONNODEBUGRANGES", "1")][..],
            ),
            (
                "-I ignores PYTHONNODEBUGRANGES",
                &["-I", crash_s][..],
                &[("PYTHONNODEBUGRANGES", "1")][..],
            ),
        ] {
            let out = run_bin_with_env(bin, None, args, envs);
            assert!(!out.status.success(), "{label} ({name})");
            assert!(
                has_caret_underline_line(&stderr_str(&out)),
                "{label} ({name}) should keep caret line:\n{}",
                stderr_str(&out)
            );
        }

        // traceback.print_exc() also suppresses caret line under -X no_debug_ranges.
        let tb_out = run_bin_with_env(bin, None, &["-X", "no_debug_ranges", tb_mod_s], &[]);
        assert!(
            tb_out.status.success(),
            "{label} tb_mod: {}",
            stderr_str(&tb_out)
        );
        let tb_err = stderr_str(&tb_out);
        assert!(
            tb_err.contains("ZeroDivisionError"),
            "{label} tb_mod:\n{tb_err}"
        );
        assert!(
            !has_caret_underline_line(&tb_err),
            "{label} tb_mod should suppress caret line:\n{tb_err}"
        );

        // SyntaxError caret formatting in traceback is independent of debug ranges.
        let syn_out = run_bin_with_env(
            bin,
            None,
            &[
                "-X",
                "no_debug_ranges",
                "-c",
                "import traceback; print(''.join(traceback.format_exception_only(SyntaxError('bad', ('f.py', 1, 3, 'a + b')))))",
            ],
            &[],
        );
        assert!(
            syn_out.status.success(),
            "{label} syntax_err: {}",
            stderr_str(&syn_out)
        );
        assert!(
            stdout_str(&syn_out).contains('^'),
            "{label} syntax_err should still show caret:\n{}",
            stdout_str(&syn_out)
        );
    });
}

// ── 5. -R ────────────────────────────────────────────────────────────────────

#[test]
fn dash_r_flag_noop_and_hash_randomization() {
    for_each_interpreter(|label, bin| {
        let out = run_bin_with_env(
            bin,
            None,
            &[
                "-R",
                "-c",
                "import sys; print('ok', sys.flags.hash_randomization)",
            ],
            &[],
        );
        assert!(out.status.success(), "{label} -R: {}", stderr_str(&out));
        assert_eq!(stdout_str(&out), "ok 1\n", "{label} -R");

        let combined = run_bin_with_env(
            bin,
            None,
            &[
                "-Rb",
                "-c",
                "import sys; print(sys.flags.hash_randomization, sys.flags.bytes_warning)",
            ],
            &[],
        );
        assert!(
            combined.status.success(),
            "{label} -Rb: {}",
            stderr_str(&combined)
        );
        assert_eq!(stdout_str(&combined), "1 1\n", "{label} -Rb");

        let overrides_seed = run_bin_with_env(
            bin,
            None,
            &[
                "-R",
                "-c",
                "import sys; print(sys.flags.hash_randomization)",
            ],
            &[("PYTHONHASHSEED", "0")],
        );
        assert!(
            overrides_seed.status.success(),
            "{label} -R + PYTHONHASHSEED=0: {}",
            stderr_str(&overrides_seed)
        );
        assert_eq!(
            stdout_str(&overrides_seed),
            "1\n",
            "{label} -R + PYTHONHASHSEED=0"
        );
    });
}

// ── 6. -b / -bb BytesWarning comparisons ─────────────────────────────────────

#[test]
fn bytes_warning_dash_b_and_bb_comparisons() {
    let matrix_script = r#"
import warnings

class MyBytes(bytes): pass
class MyStr(str): pass
class MyInt(int): pass
class MyBA(bytearray): pass

cases = [
    ("b==s", lambda: b'a' == 'a'),
    ("b!=s", lambda: b'a' != 'a'),
    ("s==b", lambda: 'a' == b'a'),
    ("s!=b", lambda: 'a' != b'a'),
    ("ba==s", lambda: bytearray(b'a') == 'a'),
    ("ba!=s", lambda: bytearray(b'a') != 'a'),
    ("s==ba", lambda: 'a' == bytearray(b'a')),
    ("s!=ba", lambda: 'a' != bytearray(b'a')),
    ("b==1", lambda: b'a' == 1),
    ("b!=1", lambda: b'a' != 1),
    ("1==b", lambda: 1 == b'a'),
    ("1!=b", lambda: 1 != b'a'),
    ("b==True", lambda: b'a' == True),
    ("b==big", lambda: b'a' == 10**30),
    ("ba==1", lambda: bytearray(b'a') == 1),
    ("ba!=1", lambda: bytearray(b'a') != 1),
    ("ba==True", lambda: bytearray(b'a') == True),
    ("b==1.0", lambda: b'a' == 1.0),
    ("b==None", lambda: b'a' == None),
    ("b==b", lambda: b'a' == b'a'),
    ("b==ba", lambda: b'a' == bytearray(b'a')),
    ("b==mv", lambda: b'a' == memoryview(b'a')),
    ("mv==s", lambda: memoryview(b'a') == 'a'),
    ("list", lambda: [b'a'] == ['a']),
    ("tuple", lambda: (b'a',) == ('a',)),
    ("in_list", lambda: b'a' in ['a']),
    ("b.__eq__(s)", lambda: b'a'.__eq__('a')),
    ("b.__ne__(s)", lambda: b'a'.__ne__('a')),
    ("b.__eq__(1)", lambda: b'a'.__eq__(1)),
    ("ba.__eq__(s)", lambda: bytearray(b'a').__eq__('a')),
    ("ba.__eq__(1)", lambda: bytearray(b'a').__eq__(1)),
    ("s.__eq__(b)", lambda: 'a'.__eq__(b'a')),
    ("1.__eq__(b)", lambda: (1).__eq__(b'a')),
    ("b.__lt__(s)", lambda: b'a'.__lt__('a')),
    ("MyBytes==s", lambda: MyBytes(b'a') == 'a'),
    ("b==MyStr", lambda: b'a' == MyStr('a')),
    ("b==MyInt", lambda: b'a' == MyInt(1)),
    ("MyBA==s", lambda: MyBA(b'a') == 'a'),
    ("str(b)", lambda: str(b'a')),
    ("str(ba)", lambda: str(bytearray(b'a'))),
]

for label, fn in cases:
    with warnings.catch_warnings(record=True) as w:
        warnings.simplefilter('always')
        res = fn()
        msgs = [(x.category.__name__, str(x.message)) for x in w]
        print(f"{label}|{res!r}|{msgs}")
"#;

    let expected_b = concat!(
        "b==s|False|[('BytesWarning', 'Comparison between bytes and string')]\n",
        "b!=s|True|[('BytesWarning', 'Comparison between bytes and string')]\n",
        "s==b|False|[('BytesWarning', 'Comparison between bytes and string')]\n",
        "s!=b|True|[('BytesWarning', 'Comparison between bytes and string')]\n",
        "ba==s|False|[('BytesWarning', 'Comparison between bytearray and string')]\n",
        "ba!=s|True|[('BytesWarning', 'Comparison between bytearray and string')]\n",
        "s==ba|False|[('BytesWarning', 'Comparison between bytearray and string')]\n",
        "s!=ba|True|[('BytesWarning', 'Comparison between bytearray and string')]\n",
        "b==1|False|[('BytesWarning', 'Comparison between bytes and int')]\n",
        "b!=1|True|[('BytesWarning', 'Comparison between bytes and int')]\n",
        "1==b|False|[('BytesWarning', 'Comparison between bytes and int')]\n",
        "1!=b|True|[('BytesWarning', 'Comparison between bytes and int')]\n",
        "b==True|False|[('BytesWarning', 'Comparison between bytes and int')]\n",
        "b==big|False|[('BytesWarning', 'Comparison between bytes and int')]\n",
        "ba==1|False|[]\n",
        "ba!=1|True|[]\n",
        "ba==True|False|[]\n",
        "b==1.0|False|[]\n",
        "b==None|False|[]\n",
        "b==b|True|[]\n",
        "b==ba|True|[]\n",
        "b==mv|True|[]\n",
        "mv==s|False|[]\n",
        "list|False|[('BytesWarning', 'Comparison between bytes and string')]\n",
        "tuple|False|[('BytesWarning', 'Comparison between bytes and string')]\n",
        "in_list|False|[('BytesWarning', 'Comparison between bytes and string')]\n",
        "b.__eq__(s)|NotImplemented|[('BytesWarning', 'Comparison between bytes and string')]\n",
        "b.__ne__(s)|NotImplemented|[('BytesWarning', 'Comparison between bytes and string')]\n",
        "b.__eq__(1)|NotImplemented|[('BytesWarning', 'Comparison between bytes and int')]\n",
        "ba.__eq__(s)|NotImplemented|[('BytesWarning', 'Comparison between bytearray and string')]\n",
        "ba.__eq__(1)|NotImplemented|[]\n",
        "s.__eq__(b)|NotImplemented|[]\n",
        "1.__eq__(b)|NotImplemented|[]\n",
        "b.__lt__(s)|NotImplemented|[]\n",
        "MyBytes==s|False|[('BytesWarning', 'Comparison between bytes and string')]\n",
        "b==MyStr|False|[('BytesWarning', 'Comparison between bytes and string')]\n",
        "b==MyInt|False|[('BytesWarning', 'Comparison between bytes and int')]\n",
        "MyBA==s|False|[('BytesWarning', 'Comparison between bytearray and string')]\n",
        "str(b)|\"b'a'\"|[('BytesWarning', 'str() on a bytes instance')]\n",
        "str(ba)|\"bytearray(b'a')\"|[('BytesWarning', 'str() on a bytearray instance')]\n",
    );

    for_each_interpreter(|label, bin| {
        // -b full comparison matrix.
        let out_b = run_bin_with_env(bin, None, &["-b", "-c", matrix_script], &[]);
        assert!(out_b.status.success(), "{label} -b: {}", stderr_str(&out_b));
        assert_eq!(stdout_str(&out_b), expected_b, "{label} -b matrix");

        // Without -b: zero warnings.
        let out_plain = run_bin_with_env(bin, None, &["-c", matrix_script], &[]);
        assert!(
            out_plain.status.success(),
            "{label} plain: {}",
            stderr_str(&out_plain)
        );
        for line in stdout_str(&out_plain).lines() {
            assert!(
                line.ends_with("|[]"),
                "{label} plain should emit no BytesWarning: {line}"
            );
        }

        // -b default stderr emission.
        let out_b_stderr = run_bin_with_env(bin, None, &["-b", "-c", "b'a' == 'a'"], &[]);
        assert!(out_b_stderr.status.success(), "{label} -b stderr");
        assert!(
            stderr_str(&out_b_stderr).contains("BytesWarning: Comparison between bytes and string"),
            "{label} -b stderr:\n{}",
            stderr_str(&out_b_stderr)
        );

        // -bb raises BytesWarning on bytes/str, bytearray/str, bytes/int, str(bytes/bytearray).
        for &(expr, expected_msg) in &[
            (
                "b'a' == 'a'",
                "BytesWarning: Comparison between bytes and string",
            ),
            (
                "b'a' != 'a'",
                "BytesWarning: Comparison between bytes and string",
            ),
            (
                "'a' == b'a'",
                "BytesWarning: Comparison between bytes and string",
            ),
            (
                "bytearray(b'a') == 'a'",
                "BytesWarning: Comparison between bytearray and string",
            ),
            (
                "b'a' == 1",
                "BytesWarning: Comparison between bytes and int",
            ),
            (
                "1 == b'a'",
                "BytesWarning: Comparison between bytes and int",
            ),
            ("str(b'a')", "BytesWarning: str() on a bytes instance"),
            (
                "str(bytearray(b'a'))",
                "BytesWarning: str() on a bytearray instance",
            ),
        ] {
            let out_bb = run_bin_with_env(bin, None, &["-bb", "-c", expr], &[]);
            assert_eq!(
                out_bb.status.code(),
                Some(1),
                "{label} -bb `{expr}` expected rc 1, stderr:\n{}",
                stderr_str(&out_bb)
            );
            assert!(
                stderr_str(&out_bb).contains(expected_msg),
                "{label} -bb `{expr}` stderr:\n{}",
                stderr_str(&out_bb)
            );
        }

        // -bb does NOT raise on bytearray == 1, bytes == bytes, or bytes == float.
        let out_bb_ok = run_bin_with_env(
            bin,
            None,
            &[
                "-bb",
                "-c",
                "assert not (bytearray(b'a') == 1); assert b'a' == b'a'; assert not (b'a' == 1.0); print('ok')",
            ],
            &[],
        );
        assert!(
            out_bb_ok.status.success(),
            "{label} -bb non-warning cases: {}",
            stderr_str(&out_bb_ok)
        );
        assert_eq!(stdout_str(&out_bb_ok), "ok\n", "{label} -bb non-warning");

        // -bb respects runtime warnings.simplefilter('ignore') inside catch_warnings().
        let out_bb_suppressed = run_bin_with_env(
            bin,
            None,
            &[
                "-bb",
                "-c",
                "import warnings\nwith warnings.catch_warnings():\n    warnings.simplefilter('ignore')\n    print(b'a' == 'a', str(b'a'))\n",
            ],
            &[],
        );
        assert!(
            out_bb_suppressed.status.success(),
            "{label} -bb suppressed: {}",
            stderr_str(&out_bb_suppressed)
        );
        assert_eq!(
            stdout_str(&out_bb_suppressed),
            "False b'a'\n",
            "{label} -bb suppressed"
        );
    });
}
