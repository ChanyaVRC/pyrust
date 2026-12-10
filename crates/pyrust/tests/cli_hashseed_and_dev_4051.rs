//! End-to-end CLI tests for `-b` / `-bb` `sys.warnoptions`, `-X dev` /
//! `PYTHONDEVMODE` enabling `faulthandler`, and `PYTHONHASHSEED` with
//! per-process SipHash-1-3 `str` / `bytes` hash randomization (issue #4051),
//! cross-checked against CPython 3.12 whenever it is available.

use std::env;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::OnceLock;

const PYTHON_ENV_VARS_TO_CLEAR: &[&str] = &[
    "PYTHONFAULTHANDLER",
    "PYTHONHASHSEED",
    "PYTHONWARNINGS",
    "PYTHONDEVMODE",
    "PYTHONPATH",
    "PYTHONSTARTUP",
    "PYTHONINSPECT",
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
            candidates.push(PathBuf::from("python3.12"));
            candidates.push(PathBuf::from(if cfg!(windows) {
                "python"
            } else {
                "python3"
            }));
            for cand in candidates {
                if let Ok(out) = Command::new(&cand).arg("--version").output()
                    && out.status.success()
                    && String::from_utf8_lossy(&out.stdout).starts_with("Python 3.12.")
                {
                    return Some(cand);
                }
            }
            None
        })
        .clone()
}

type WarnCase<'a> = (&'a [&'a str], &'a [(&'a str, &'a str)]);
type DevCase<'a> = (&'a [&'a str], &'a [(&'a str, &'a str)], &'a str);

fn run(bin: &Path, args: &[&str], envs: &[(&str, &str)]) -> Output {
    let mut cmd = Command::new(bin);
    for key in PYTHON_ENV_VARS_TO_CLEAR {
        cmd.env_remove(key);
    }
    for (k, v) in envs {
        cmd.env(k, v);
    }
    cmd.args(args).output().expect("spawn interpreter")
}

fn stdout_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n")
}

fn stderr_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).replace("\r\n", "\n")
}

/// Run `args` under pyrust and, when available, CPython 3.12; both must agree
/// on the exit code, stdout and stderr.  Returns pyrust's stdout.
fn parity(args: &[&str], envs: &[(&str, &str)]) -> String {
    let ours = run(&pyrust_bin(), args, envs);
    if let Some(py) = cpython312_bin() {
        let theirs = run(&py, args, envs);
        assert_eq!(
            ours.status.code(),
            theirs.status.code(),
            "exit code for {args:?} {envs:?}\npyrust stderr: {}\ncpython stderr: {}",
            stderr_of(&ours),
            stderr_of(&theirs)
        );
        assert_eq!(
            stdout_of(&ours),
            stdout_of(&theirs),
            "stdout for {args:?} {envs:?}"
        );
        assert_eq!(
            stderr_of(&ours),
            stderr_of(&theirs),
            "stderr for {args:?} {envs:?}"
        );
    }
    assert!(
        ours.status.success(),
        "pyrust failed for {args:?} {envs:?}: {}",
        stderr_of(&ours)
    );
    stdout_of(&ours)
}

fn pyrust_stdout(args: &[&str], envs: &[(&str, &str)]) -> String {
    let out = run(&pyrust_bin(), args, envs);
    assert!(
        out.status.success(),
        "pyrust failed for {args:?} {envs:?}: {}",
        stderr_of(&out)
    );
    stdout_of(&out)
}

// ── Part A: -b / -bb populate sys.warnoptions ────────────────────────────────

const WARN_PROBE: &str = "import sys, warnings; print(sys.warnoptions); \
     print([(a, c.__name__) for a, m, c, mod, ln in warnings.filters][:4])";

#[test]
fn bytes_warning_flags_populate_sys_warnoptions() {
    assert_eq!(
        pyrust_stdout(&["-b", "-c", "import sys; print(sys.warnoptions)"], &[]),
        "['default::BytesWarning']\n"
    );
    assert_eq!(
        pyrust_stdout(&["-bb", "-c", "import sys; print(sys.warnoptions)"], &[]),
        "['error::BytesWarning']\n"
    );
    assert_eq!(
        pyrust_stdout(&["-c", "import sys; print(sys.warnoptions)"], &[]),
        "[]\n"
    );
}

#[test]
fn bytes_warning_warnoptions_order_matches_cpython() {
    let cases: &[WarnCase<'_>] = &[
        (&["-b", "-c", WARN_PROBE], &[]),
        (&["-bb", "-c", WARN_PROBE], &[]),
        (&["-bb", "-b", "-c", WARN_PROBE], &[]),
        (&["-b", "-bb", "-c", WARN_PROBE], &[]),
        (&["-bbb", "-c", WARN_PROBE], &[]),
        (&["-b", "-W", "ignore", "-c", WARN_PROBE], &[]),
        (&["-W", "ignore", "-b", "-c", WARN_PROBE], &[]),
        (
            &["-bb", "-W", "once", "-c", WARN_PROBE],
            &[("PYTHONWARNINGS", "ignore")],
        ),
        (
            &["-b", "-X", "dev", "-c", WARN_PROBE],
            &[("PYTHONWARNINGS", "ignore")],
        ),
        (&["-b", "-c", WARN_PROBE], &[("PYTHONDEVMODE", "1")]),
        (
            &["-b", "-E", "-c", WARN_PROBE],
            &[("PYTHONWARNINGS", "ignore")],
        ),
        (
            &["-b", "-I", "-c", WARN_PROBE],
            &[("PYTHONWARNINGS", "ignore")],
        ),
        (&["-X", "dev", "-c", WARN_PROBE], &[]),
    ];
    for (args, envs) in cases {
        parity(args, envs);
    }
}

#[test]
fn bytes_warning_subprocess_args_from_interpreter_flags() {
    // `subprocess._args_from_interpreter_flags` removes the BytesWarning entry
    // from `sys.warnoptions`; that raised `ValueError` while `-b` left
    // `sys.warnoptions` empty.
    let script = "import subprocess; print(subprocess._args_from_interpreter_flags())";
    for flag in ["-b", "-bb"] {
        parity(&[flag, "-c", script], &[]);
    }
}

#[test]
fn bytes_warning_filters_still_fire() {
    let script = "b'a' == 'a'; print('done')";
    let default = parity(&["-b", "-c", script], &[]);
    assert_eq!(default, "done\n");
    let out = run(&pyrust_bin(), &["-bb", "-c", script], &[]);
    assert!(!out.status.success());
    assert!(stderr_of(&out).contains("BytesWarning: Comparison between bytes and string"));
}

// ── Part B: -X dev / PYTHONDEVMODE enable faulthandler ───────────────────────

const FAULT_PROBE: &str =
    "import faulthandler, sys; print(faulthandler.is_enabled(), sys.flags.dev_mode)";

#[test]
fn dev_mode_enables_faulthandler() {
    let cases: &[DevCase<'_>] = &[
        (&["-c", FAULT_PROBE], &[], "False False\n"),
        (&["-X", "dev", "-c", FAULT_PROBE], &[], "True True\n"),
        (
            &["-c", FAULT_PROBE],
            &[("PYTHONDEVMODE", "1")],
            "True True\n",
        ),
        // Any non-empty value enables dev mode, `0` included.
        (
            &["-c", FAULT_PROBE],
            &[("PYTHONDEVMODE", "0")],
            "True True\n",
        ),
        (
            &["-c", FAULT_PROBE],
            &[("PYTHONDEVMODE", "")],
            "False False\n",
        ),
        // `-E` / `-I` ignore PYTHONDEVMODE but not `-X dev`.
        (
            &["-E", "-c", FAULT_PROBE],
            &[("PYTHONDEVMODE", "1")],
            "False False\n",
        ),
        (
            &["-I", "-c", FAULT_PROBE],
            &[("PYTHONDEVMODE", "1")],
            "False False\n",
        ),
        (&["-E", "-X", "dev", "-c", FAULT_PROBE], &[], "True True\n"),
        (&["-I", "-X", "dev", "-c", FAULT_PROBE], &[], "True True\n"),
        (
            &["-X", "dev", "-X", "faulthandler", "-c", FAULT_PROBE],
            &[],
            "True True\n",
        ),
        (
            &["-X", "faulthandler", "-c", FAULT_PROBE],
            &[],
            "True False\n",
        ),
        (
            &["-c", FAULT_PROBE],
            &[("PYTHONDEVMODE", "1"), ("PYTHONFAULTHANDLER", "1")],
            "True True\n",
        ),
    ];
    for (args, envs, expected) in cases {
        assert_eq!(&pyrust_stdout(args, envs), expected, "{args:?} {envs:?}");
        parity(args, envs);
    }
}

#[test]
fn dev_mode_faulthandler_can_be_disabled_and_reenabled() {
    let script = "import faulthandler\nprint(faulthandler.is_enabled())\n\
                  faulthandler.disable()\nprint(faulthandler.is_enabled())\n\
                  faulthandler.enable()\nprint(faulthandler.is_enabled())";
    assert_eq!(
        parity(&["-X", "dev", "-c", script], &[]),
        "True\nFalse\nTrue\n"
    );
}

#[test]
fn dev_mode_faulthandler_applies_to_script_and_module_runs() {
    let dir = env::temp_dir().join(format!("pyrust_4051_dev_{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let script = dir.join("probe.py");
    std::fs::write(&script, format!("{FAULT_PROBE}\n")).expect("write script");
    let script_str = script.to_string_lossy().into_owned();
    assert_eq!(parity(&["-X", "dev", &script_str], &[]), "True True\n");
    let _ = std::fs::remove_dir_all(&dir);
}

// ── Part C: PYTHONHASHSEED and SipHash-1-3 hashing ───────────────────────────

const HASH_PROBE: &str = "import sys; print(sys.flags.hash_randomization, hash(''), hash(b''), \
     hash('a'), hash('abc'), hash(b'abc'), hash('\\u3042'), hash('\\xe9'), \
     hash('\\U0001f600'), hash('a\\u3042'))";

#[test]
fn pythonhashseed_zero_is_deterministic_and_matches_cpython() {
    let out = parity(&["-c", HASH_PROBE], &[("PYTHONHASHSEED", "0")]);
    assert_eq!(
        out,
        "0 0 0 4644417185603328019 -4594863902769663758 -4594863902769663758 \
         4351142102496506432 6047309291227476195 -3536540696076613844 5142245912897157587\n"
    );
}

#[test]
fn pythonhashseed_integer_seeds_match_cpython() {
    let expected: &[(&str, &str)] = &[
        (
            "1",
            "1 0 0 -3012895188637184397 -4667308735975688587 -4667308735975688587 \
             7452109112600939960 8133168473585362875 7663130467274561019 -1946352383245626563\n",
        ),
        (
            "123",
            "1 0 0 -4226623170815027173 -6019719312852672851 -6019719312852672851 \
             -5866874280807087868 2030960749240960898 -8059949960423113297 -3917019913437907019\n",
        ),
        (
            "4294967295",
            "1 0 0 -5989683813037840249 -6122489556238538401 -6122489556238538401 \
             6164198931382242756 -5741392403324874290 -5273353973323107289 -4227080312245894165\n",
        ),
    ];
    for (seed, want) in expected {
        let out = parity(&["-c", HASH_PROBE], &[("PYTHONHASHSEED", seed)]);
        assert_eq!(&out, want, "PYTHONHASHSEED={seed}");
    }
    // strtoul accepts surrounding sign / leading whitespace and leading zeros.
    for seed in ["00", "-0", "+0"] {
        let out = parity(&["-c", HASH_PROBE], &[("PYTHONHASHSEED", seed)]);
        assert!(
            out.starts_with("0 0 0 4644417185603328019"),
            "{seed}: {out}"
        );
    }
    for seed in ["+7", " 7", "007"] {
        let out = parity(&["-c", HASH_PROBE], &[("PYTHONHASHSEED", seed)]);
        assert!(out.contains("6412522626967419924"), "{seed}: {out}");
    }
}

#[test]
fn pythonhashseed_exotic_values_match_cpython() {
    // `-1` is a valid seed (4294967295) only where `unsigned long` is 32 bits;
    // whichever the platform does, pyrust must do the same as CPython.
    for seed in [
        "-1",
        "-2",
        "-4294967295",
        "4294967296",
        "99999999999999999999999",
    ] {
        let ours = run(
            &pyrust_bin(),
            &["-c", HASH_PROBE],
            &[("PYTHONHASHSEED", seed)],
        );
        if let Some(py) = cpython312_bin() {
            let theirs = run(&py, &["-c", HASH_PROBE], &[("PYTHONHASHSEED", seed)]);
            assert_eq!(ours.status.code(), theirs.status.code(), "seed {seed}");
            assert_eq!(stdout_of(&ours), stdout_of(&theirs), "seed {seed}");
            assert_eq!(stderr_of(&ours), stderr_of(&theirs), "seed {seed}");
        }
    }
}

#[test]
fn pythonhashseed_random_and_default_randomize_per_process() {
    let probe = "import sys; print(sys.flags.hash_randomization, hash('a'), hash(b'a'))";
    for envs in [&[][..], &[("PYTHONHASHSEED", "random")][..]] {
        let first = pyrust_stdout(&["-c", probe], envs);
        let second = pyrust_stdout(&["-c", probe], envs);
        assert!(first.starts_with("1 "), "{envs:?}: {first}");
        assert_ne!(first, second, "{envs:?}: hash('a') must differ per process");
        // str('a') and bytes(b'a') still hash alike within one process.
        let parts: Vec<&str> = first.split_whitespace().collect();
        assert_eq!(parts[1], parts[2], "hash('a') == hash(b'a')");
    }
    assert_eq!(
        parity(
            &["-c", "import sys; print(sys.flags.hash_randomization)"],
            &[("PYTHONHASHSEED", "random")]
        ),
        "1\n"
    );
}

#[test]
fn hash_randomization_ignores_seed_with_dash_r_dash_e_dash_i() {
    let probe = "import sys; print(sys.flags.hash_randomization, hash('a'))";
    let seed0 = "0 4644417185603328019\n";
    for args in [&["-R"][..], &["-E"][..], &["-I"][..]] {
        let mut argv: Vec<&str> = args.to_vec();
        argv.extend(["-c", probe]);
        let envs = [("PYTHONHASHSEED", "0")];
        let first = pyrust_stdout(&argv, &envs);
        let second = pyrust_stdout(&argv, &envs);
        assert!(first.starts_with("1 "), "{args:?}: {first}");
        assert_ne!(first, seed0, "{args:?} must not use the seed-0 secret");
        assert_ne!(first, second, "{args:?} must randomize per process");
        // The flag value is what CPython reports too.
        parity(
            &[
                args[0],
                "-c",
                "import sys; print(sys.flags.hash_randomization)",
            ],
            &envs,
        );
    }
    // An unparsable seed is never read under `-R`, `-E` or `-I`.
    for flag in ["-R", "-E", "-I"] {
        let out = parity(
            &[
                flag,
                "-c",
                "import sys; print(sys.flags.hash_randomization)",
            ],
            &[("PYTHONHASHSEED", "abc")],
        );
        assert_eq!(out, "1\n", "{flag}");
    }
}

#[test]
fn invalid_pythonhashseed_is_a_startup_fatal_error() {
    for seed in ["abc", "7x", "0x10", "1.5", " ", "+", "-", "4294967296"] {
        let ours = run(
            &pyrust_bin(),
            &["-c", "print('ran')"],
            &[("PYTHONHASHSEED", seed)],
        );
        assert_eq!(ours.status.code(), Some(1), "seed {seed:?}");
        assert_eq!(stdout_of(&ours), "", "seed {seed:?}");
        assert_eq!(
            stderr_of(&ours),
            "Fatal Python error: config_init_hash_seed: PYTHONHASHSEED must be \"random\" \
             or an integer in range [0; 4294967295]\nPython runtime state: preinitialized\n\n",
            "seed {seed:?}"
        );
        if let Some(py) = cpython312_bin() {
            let theirs = run(&py, &["-c", "print('ran')"], &[("PYTHONHASHSEED", seed)]);
            assert_eq!(ours.status.code(), theirs.status.code(), "seed {seed:?}");
            assert_eq!(stderr_of(&ours), stderr_of(&theirs), "seed {seed:?}");
        }
    }
    // Informational options never initialise the hash seed.
    for flag in ["--version", "-h"] {
        let out = run(&pyrust_bin(), &[flag], &[("PYTHONHASHSEED", "abc")]);
        assert!(out.status.success(), "{flag}: {}", stderr_of(&out));
    }
    // An empty value is treated as unset.
    assert_eq!(
        parity(
            &["-c", "import sys; print(sys.flags.hash_randomization)"],
            &[("PYTHONHASHSEED", "")]
        ),
        "1\n"
    );
}

/// `hash()` of `str` / `bytes` at every length around the SipHash block
/// boundary, for each PEP 393 width, must match CPython exactly.
#[test]
fn siphash_str_and_bytes_match_cpython_for_all_widths_and_lengths() {
    let script = "
import sys
out = []
for n in range(0, 40):
    out.append(hash('a' * n))
    out.append(hash('\\xe9' * n))
    out.append(hash('\\u3042' * n))
    out.append(hash('\\U0001f600' * n))
    out.append(hash('\\ud800' * n))
    out.append(hash(bytes(range(n))))
    out.append(hash(memoryview(bytes(range(n)))))
print(out)
";
    for seed in ["0", "1", "123", "4294967295"] {
        parity(&["-c", script], &[("PYTHONHASHSEED", seed)]);
    }
}

#[test]
fn composite_hashes_follow_the_seeded_string_hash() {
    let script = "
import datetime
print(hash(('a', b'b', 'c')))
print(hash(frozenset({'a', 'b', 'c'})))
print(hash(frozenset({b'a', 'b', 1})))
print(hash(slice('a', b'b', 1)))
print(hash(datetime.date(2024, 1, 2)))
print(hash(datetime.datetime(2024, 1, 2, 3, 4, 5, 6)))
print(hash(datetime.time(3, 4, 5, 6)))
print(hash(datetime.timedelta(days=3, seconds=4)))
class S(str): pass
class B(bytes): pass
print(hash(S('a')) == hash('a'), hash(B(b'a')) == hash(b'a'))
d = {'a': 1, b'a': 2, 'b': 3}
print(d['a'], d[b'a'], d['b'], 'a' in {'a'}, b'a' in {b'a'})
";
    for seed in ["0", "123"] {
        parity(&["-c", script], &[("PYTHONHASHSEED", seed)]);
    }
}
