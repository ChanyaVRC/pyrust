#[path = "support/child_limits.rs"]
mod child_limits;

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use child_limits::{ChildLimits, run_and_capture_with_limits};

fn find_python_executable(root: &Path) -> PathBuf {
    if let Some(python) = env::var_os("PYRUST_PYTHON") {
        return PathBuf::from(python);
    }

    // Search `root` and its ancestors for a .venv directory.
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

    // Fallback when .venv is not present.  Prefer a versioned `python3.12`
    // executable so that platforms with both 3.11 and 3.12 installed pick
    // the one pyrust's parity tests are written against — some CPython
    // APIs changed slot semantics between versions (`sorted(reverse=…)`,
    // for example, switched from `__index__` in 3.11 to `bool()` in 3.12),
    // and the test fixtures lock in 3.12 behaviour.
    // Windows: prefer `python` over `py` — GitHub Actions and most local
    // setups alias `python` to the `setup-python`-installed interpreter
    // (or the user's PATH-default), while `py` is the Python launcher
    // which picks the highest installed version per `py.ini`, often
    // newer (and behaviour-divergent) than the project's pinned 3.12.
    let candidates: &[&str] = if cfg!(windows) {
        &["python3.12", "python", "py"]
    } else {
        &["python3.12", "python3"]
    };
    for candidate in candidates {
        if Command::new(candidate)
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
        {
            return PathBuf::from(candidate);
        }
    }
    PathBuf::from(candidates.last().copied().unwrap_or("python3"))
}

/// Confirm `python` is CPython 3.12+ (the slot semantics target).  Emits a
/// warning if not — doesn't fail the test, because the developer may have
/// deliberately pointed `PYRUST_PYTHON` at a different version.
fn warn_if_python_version_off_target(python: &Path) {
    let out = match Command::new(python)
        .args([
            "-c",
            "import sys; print(sys.version_info[0], sys.version_info[1])",
        ])
        .output()
    {
        Ok(o) if o.status.success() => o.stdout,
        _ => return,
    };
    let raw = String::from_utf8_lossy(&out);
    let mut parts = raw.split_whitespace();
    let major: u32 = match parts.next().and_then(|s| s.parse().ok()) {
        Some(n) => n,
        None => return,
    };
    let minor: u32 = match parts.next().and_then(|s| s.parse().ok()) {
        Some(n) => n,
        None => return,
    };
    if (major, minor) < (3, 12) {
        eprintln!(
            "WARNING: parity test is running CPython {major}.{minor}, but pyrust \
             pins behaviour to 3.12+ (see `.python-version`).  Some test \
             fixtures may report spurious mismatches.  Override with \
             PYRUST_PYTHON=/path/to/python3.12 or add 3.12 to a local .venv."
        );
    }
}

/// Return true if `line` looks like a CPython warning header of the form:
///   <file>:<lineno>: SomeWarning: <message>
/// Detected by requiring "Warning:" in the line and a ":<digits>" in the prefix.
fn is_cpython_warning_header(line: &str) -> bool {
    let Some(warn_pos) = line.find("Warning:") else {
        return false;
    };
    let prefix = &line[..warn_pos];
    let mut chars = prefix.chars().peekable();
    while let Some(c) = chars.next() {
        if c == ':' && chars.peek().is_some_and(|d| d.is_ascii_digit()) {
            return true;
        }
    }
    false
}

fn normalize_pythonish_output(raw: &str) -> String {
    // CPython emits SyntaxWarnings to stderr at compile time for unrecognized
    // escape sequences and similar issues.  The harness merges stdout+stderr, so
    // these lines appear in CPython output but not pyrust output.  Strip:
    //   <file>:<lineno>: SyntaxWarning: <message>
    //     <source context line>   (indented, follows the header)
    let mut skip_context = false;
    let mut out: Vec<&str> = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim_start();
        if skip_context {
            // The source-context line that follows a warning header is indented.
            if line.starts_with(' ') || line.starts_with('\t') {
                continue;
            }
            skip_context = false;
        }
        if trimmed.starts_with("Traceback (most recent call last):")
            || trimmed.starts_with("File \"")
            || is_cpython_warning_header(trimmed)
        {
            if is_cpython_warning_header(trimmed) {
                skip_context = true;
            }
            continue;
        }
        // Strip PEP 657 underline markers (`^` and `~` lines).  CPython emits
        // precise column markers (e.g. `    ~~^^~~~`) while pyrust emits a
        // simpler full-width `^` underline.  Strip both so the parity diff
        // focuses on the exception message and echoed source line only.
        if !trimmed.is_empty() && trimmed.chars().all(|c| c == '^' || c == '~') {
            continue;
        }
        out.push(line.trim_end());
    }
    out.join("\n")
}

fn collect_test_scripts(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return,
    };

    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_test_scripts(&path, out);
            continue;
        }

        if let Some(name) = path.file_name().and_then(|s| s.to_str())
            && name.starts_with("test_")
            && name.ends_with(".py")
        {
            out.push(path);
        }
    }
}

/// Focused mismatch report: the first divergent (normalized) line with ±3
/// lines of context from both interpreters, so the signal is not buried in two
/// full transcripts.  Capped raw transcripts follow for orientation.
fn mismatch_report(name: &str, py_norm: &str, rust_norm: &str) -> String {
    const CONTEXT: usize = 3;
    const RAW_CAP: usize = 40;

    let py_lines: Vec<&str> = py_norm.lines().collect();
    let rust_lines: Vec<&str> = rust_norm.lines().collect();
    let common = py_lines.len().min(rust_lines.len());
    let divergence = (0..common)
        .find(|&i| py_lines[i] != rust_lines[i])
        .unwrap_or(common);
    let start = divergence.saturating_sub(CONTEXT);

    let mut out = format!(
        "[{name}] output mismatch (first divergence at normalized line {}; \
         Python {} lines, PyRust {} lines)\n",
        divergence + 1,
        py_lines.len(),
        rust_lines.len()
    );
    let side = |label: &str, lines: &[&str]| {
        let mut s = format!("--- {label} around divergence ---\n");
        for (offset, line) in lines
            .iter()
            .enumerate()
            .skip(start)
            .take(CONTEXT * 2 + 1)
            .map(|(i, l)| (i, *l))
        {
            let marker = if offset == divergence { ">>" } else { "  " };
            s.push_str(&format!("{marker} {:>4} | {line}\n", offset + 1));
        }
        if divergence >= lines.len() {
            s.push_str(&format!(">> {:>4} | <end of output>\n", lines.len() + 1));
        }
        s
    };
    out.push_str(&side("Python", &py_lines));
    out.push_str(&side("PyRust", &rust_lines));

    let capped = |label: &str, text: &str| {
        let lines: Vec<&str> = text.lines().collect();
        let shown = lines.len().min(RAW_CAP);
        let mut s = format!("--- {label} (normalized, first {shown} lines) ---\n");
        s.push_str(&lines[..shown].join("\n"));
        if lines.len() > RAW_CAP {
            s.push_str(&format!("\n… {} more lines", lines.len() - RAW_CAP));
        }
        s.push('\n');
        s
    };
    out.push_str(&capped("Python", py_norm));
    out.push_str(&capped("PyRust", rust_norm));
    out.push_str(&format!(
        "re-run just this fixture: PYRUST_PARITY_FILTER={} cargo test --release --test parity_compare\n",
        Path::new(name)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(name)
    ));
    out
}

/// 1-indexed shard specification parsed from `PYRUST_PARITY_SHARD=<i>/<n>`
/// (`1 <= index <= total`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ShardSpec {
    index: usize,
    total: usize,
}

fn read_env_utf8(var_name: &str) -> Result<Option<String>, String> {
    let Some(raw) = env::var_os(var_name) else {
        return Ok(None);
    };
    raw.into_string()
        .map(Some)
        .map_err(|bad| format!("{var_name} must be valid UTF-8 (got {bad:?})"))
}

/// Parse a 1-indexed shard spec of the form `<i>/<n>` (`1 <= i <= n`).
///
/// Rejects empty strings, whitespace, signs, non-ASCII digits, extra slashes,
/// `n == 0`, `i == 0`, `i > n`, and integer overflow.
fn parse_shard_spec(raw: &str) -> Result<ShardSpec, String> {
    let Some((idx_str, total_str)) = raw.split_once('/') else {
        return Err(format!(
            "invalid PYRUST_PARITY_SHARD={raw:?}: expected 1-indexed <i>/<n> (e.g. 1/4)"
        ));
    };
    if total_str.contains('/')
        || idx_str.is_empty()
        || total_str.is_empty()
        || !idx_str.bytes().all(|b| b.is_ascii_digit())
        || !total_str.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(format!(
            "invalid PYRUST_PARITY_SHARD={raw:?}: expected 1-indexed <i>/<n> with positive integers (e.g. 1/4)"
        ));
    }
    let index = idx_str.parse::<usize>().map_err(|_| {
        format!(
            "invalid PYRUST_PARITY_SHARD={raw:?}: shard index overflows usize (expected 1-indexed <i>/<n>)"
        )
    })?;
    let total = total_str.parse::<usize>().map_err(|_| {
        format!(
            "invalid PYRUST_PARITY_SHARD={raw:?}: total shard count overflows usize (expected 1-indexed <i>/<n>)"
        )
    })?;
    if total == 0 {
        return Err(format!(
            "invalid PYRUST_PARITY_SHARD={raw:?}: total shard count must be >= 1 (expected 1-indexed <i>/<n>, e.g. 1/4)"
        ));
    }
    if index == 0 {
        return Err(format!(
            "invalid PYRUST_PARITY_SHARD={raw:?}: shard index is 1-indexed and must be in 1..={total} (e.g. 1/{total})"
        ));
    }
    if index > total {
        return Err(format!(
            "invalid PYRUST_PARITY_SHARD={raw:?}: shard index {index} exceeds total shard count {total} (expected 1-indexed <i>/<n> with 1 <= i <= n)"
        ));
    }
    Ok(ShardSpec { index, total })
}

fn parse_shard_env(raw: Option<&str>) -> Result<Option<ShardSpec>, String> {
    raw.map(parse_shard_spec).transpose()
}

/// Deterministic strided (round-robin) sharding over an ordered slice:
/// shard `i/n` receives elements at indices `idx % n == i - 1`.
///
/// Interleaving spreads slow/fast fixture directories evenly across shards,
/// preserves the sorted order within each shard, covers 100% of items with
/// zero overlap and zero drops, and keeps shard sizes balanced within 1.
fn select_shard<T: Clone>(items: &[T], shard: ShardSpec) -> Vec<T> {
    let target = shard.index - 1;
    items
        .iter()
        .enumerate()
        .filter(|(idx, _)| idx % shard.total == target)
        .map(|(_, item)| item.clone())
        .collect()
}

/// Parse `PYRUST_PARITY_LIST`:
/// - `None`, empty, `0`, `false`, `no`, `off` (case-insensitive) -> `Ok(false)`
/// - `1`, `true`, `yes`, `on` (case-insensitive) -> `Ok(true)`
/// - anything else -> descriptive `Err`
fn parse_list_flag(raw: Option<&str>) -> Result<bool, String> {
    let Some(text) = raw else {
        return Ok(false);
    };
    match text.trim().to_ascii_lowercase().as_str() {
        "" | "0" | "false" | "no" | "off" => Ok(false),
        "1" | "true" | "yes" | "on" => Ok(true),
        _ => Err(format!(
            "invalid PYRUST_PARITY_LIST={text:?}: expected 1/true/yes/on (enable) or 0/false/no/off/empty (disable)"
        )),
    }
}

/// Format `path` relative to `root` using forward slashes so fixture paths and
/// `PYRUST_PARITY_LIST=1` output are identical across Windows, Linux, and macOS.
fn normalize_relative_path(root: &Path, path: &Path) -> String {
    let rel = path.strip_prefix(root).unwrap_or(path);
    rel.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// Apply the deterministic fixture selection pipeline:
///   discover -> stable sort -> PYRUST_PARITY_FILTER -> PYRUST_PARITY_SHARD
fn select_fixtures(
    root: &Path,
    discovered: &[PathBuf],
    filter: Option<&str>,
    shard: Option<ShardSpec>,
) -> Result<Vec<PathBuf>, String> {
    let mut selected = discovered.to_vec();
    selected.sort_by(|a, b| {
        a.strip_prefix(root)
            .unwrap_or(a)
            .cmp(b.strip_prefix(root).unwrap_or(b))
    });

    if let Some(filter) = filter {
        selected.retain(|p| {
            p.to_str().is_some_and(|s| s.contains(filter))
                || normalize_relative_path(root, p).contains(filter)
        });
        if selected.is_empty() {
            return Err(format!(
                "PYRUST_PARITY_FILTER={filter} matched no fixture under tests/cases/"
            ));
        }
    }

    if let Some(shard) = shard {
        selected = select_shard(&selected, shard);
    }

    Ok(selected)
}

/// Format dry-run `PYRUST_PARITY_LIST=1` output: one normalized relative path
/// per line followed by a concise `#`-prefixed summary footer.
fn format_list_output(
    selected: &[String],
    total_discovered: usize,
    filter: Option<&str>,
    shard: Option<ShardSpec>,
) -> String {
    let mut out = String::new();
    for path in selected {
        out.push_str(path);
        out.push('\n');
    }
    let mut qualifiers = Vec::new();
    if let Some(filter) = filter {
        qualifiers.push(format!("filter={filter:?}"));
    }
    if let Some(shard) = shard {
        qualifiers.push(format!("shard {}/{}", shard.index, shard.total));
    }
    if qualifiers.is_empty() {
        out.push_str(&format!(
            "# listed {} of {} parity fixture(s)\n",
            selected.len(),
            total_discovered
        ));
    } else {
        out.push_str(&format!(
            "# listed {} of {} parity fixture(s) ({})\n",
            selected.len(),
            total_discovered,
            qualifiers.join(", ")
        ));
    }
    out
}

#[test]
fn compare_against_python_reference_for_all_py_tests() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let tests_dir = root.join("tests");
    let cases_dir = tests_dir.join("cases");

    let list_mode = read_env_utf8("PYRUST_PARITY_LIST")
        .and_then(|raw| parse_list_flag(raw.as_deref()))
        .unwrap_or_else(|e| panic!("{e}"));
    let shard = read_env_utf8("PYRUST_PARITY_SHARD")
        .and_then(|raw| parse_shard_env(raw.as_deref()))
        .unwrap_or_else(|e| panic!("{e}"));
    let filter = read_env_utf8("PYRUST_PARITY_FILTER").unwrap_or_else(|e| panic!("{e}"));

    let mut discovered: Vec<PathBuf> = Vec::new();
    collect_test_scripts(&cases_dir, &mut discovered);
    assert!(
        !discovered.is_empty(),
        "no test_*.py found under tests/cases/"
    );
    let total_discovered = discovered.len();

    // Exact selection order:
    //   discover -> stable sort -> PYRUST_PARITY_FILTER -> PYRUST_PARITY_SHARD -> list/run
    let scripts = select_fixtures(&root, &discovered, filter.as_deref(), shard)
        .unwrap_or_else(|e| panic!("{e}"));

    if list_mode {
        let listed: Vec<String> = scripts
            .iter()
            .map(|p| normalize_relative_path(&root, p))
            .collect();
        print!(
            "{}",
            format_list_output(&listed, total_discovered, filter.as_deref(), shard)
        );
        return;
    }

    if scripts.is_empty() {
        return;
    }

    let pyrust_bin = PathBuf::from(
        env::var("CARGO_BIN_EXE_pyrust")
            .expect("CARGO_BIN_EXE_pyrust is not set; run with cargo test"),
    );
    let python = find_python_executable(&root);
    warn_if_python_version_off_target(&python);

    // Fixtures are independent processes: run them across a worker pool.
    // The CPython and pyrust runs of one fixture stay sequential on one
    // worker, so fixtures that create fixture-named scratch files keep their
    // existing single-run file discipline.  PYRUST_PARITY_JOBS=1 restores the
    // serial order.
    let jobs = env::var("PYRUST_PARITY_JOBS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|&n| n >= 1)
        .unwrap_or_else(|| thread::available_parallelism().map_or(1, |n| n.get()))
        .clamp(1, 32)
        .min(scripts.len());

    // Validate environment overrides once up front so a bad PYRUST_PARITY_MEM_MB
    // or PYRUST_PARITY_TIMEOUT_S fails immediately rather than per-worker.
    let child_limits = ChildLimits::from_env();

    let next = AtomicUsize::new(0);
    let failures: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

    thread::scope(|scope| {
        for _ in 0..jobs {
            scope.spawn(|| {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(script) = scripts.get(index) else {
                        break;
                    };
                    let name = script
                        .strip_prefix(&root)
                        .ok()
                        .and_then(|p| p.to_str())
                        .unwrap_or("<unknown>")
                        .to_string();

                    let py_out = match run_and_capture_with_limits(
                        &python,
                        &[script.as_path()],
                        &[],
                        child_limits,
                    ) {
                        Ok(out) => out,
                        Err(err) => {
                            failures.lock().unwrap().push((
                                name.clone(),
                                format!("[{name}] Python run failed:\n{err}"),
                            ));
                            continue;
                        }
                    };
                    let rust_out = match run_and_capture_with_limits(
                        &pyrust_bin,
                        &[script.as_path()],
                        &[],
                        child_limits,
                    ) {
                        Ok(out) => out,
                        Err(err) => {
                            failures.lock().unwrap().push((
                                name.clone(),
                                format!("[{name}] PyRust run failed:\n{err}"),
                            ));
                            continue;
                        }
                    };

                    let py_norm = normalize_pythonish_output(&py_out);
                    let rust_norm = normalize_pythonish_output(&rust_out);
                    if py_norm != rust_norm {
                        let report = mismatch_report(&name, &py_norm, &rust_norm);
                        failures.lock().unwrap().push((name, report));
                    }
                }
            });
        }
    });

    let mut failures = failures.into_inner().unwrap();
    failures.sort();
    if !failures.is_empty() {
        panic!(
            "Python parity failed for {} file(s):\n\n{}",
            failures.len(),
            failures
                .iter()
                .map(|(_, report)| report.as_str())
                .collect::<Vec<_>>()
                .join("\n\n")
        );
    }
}

#[cfg(test)]
mod shard_and_list_tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn parse_shard_spec_accepts_valid_inputs() {
        assert_eq!(
            parse_shard_spec("1/1"),
            Ok(ShardSpec { index: 1, total: 1 })
        );
        assert_eq!(
            parse_shard_spec("1/4"),
            Ok(ShardSpec { index: 1, total: 4 })
        );
        assert_eq!(
            parse_shard_spec("2/4"),
            Ok(ShardSpec { index: 2, total: 4 })
        );
        assert_eq!(
            parse_shard_spec("4/4"),
            Ok(ShardSpec { index: 4, total: 4 })
        );
        assert_eq!(
            parse_shard_spec("10/100"),
            Ok(ShardSpec {
                index: 10,
                total: 100
            })
        );
        assert_eq!(parse_shard_env(None), Ok(None));
        assert_eq!(
            parse_shard_env(Some("3/4")),
            Ok(Some(ShardSpec { index: 3, total: 4 }))
        );
    }

    #[test]
    fn parse_shard_spec_rejects_invalid_inputs() {
        let invalid_cases = [
            "",
            "0/4",
            "5/4",
            "1/0",
            "0/0",
            "-1/4",
            "+1/4",
            "1/-4",
            "abc",
            "1/abc",
            "abc/4",
            "1/2/3",
            "1/",
            "/2",
            "/",
            " 1/4",
            "1/4 ",
            "1 / 4",
            "1/4x",
            "999999999999999999999999999999/1",
            "1/999999999999999999999999999999",
        ];
        for bad in invalid_cases {
            let err = parse_shard_spec(bad)
                .expect_err(&format!("expected PYRUST_PARITY_SHARD={bad:?} to fail"));
            assert!(
                err.contains("PYRUST_PARITY_SHARD"),
                "error for {bad:?} should name PYRUST_PARITY_SHARD: {err}"
            );
            assert!(
                err.contains("1-indexed"),
                "error for {bad:?} should state 1-indexed format: {err}"
            );
        }
    }

    #[test]
    fn select_shard_covers_all_items_with_zero_overlap_and_balance() {
        for size in [0usize, 1, 2, 7, 100, 2178] {
            let items: Vec<usize> = (0..size).collect();
            for total in [1usize, 2, 3, 4, 7] {
                let mut seen = BTreeSet::new();
                let mut min_len = usize::MAX;
                let mut max_len = 0usize;

                for index in 1..=total {
                    let shard = ShardSpec { index, total };
                    let slice = select_shard(&items, shard);
                    min_len = min_len.min(slice.len());
                    max_len = max_len.max(slice.len());

                    // Preserves sorted order within each shard.
                    assert!(
                        slice.windows(2).all(|w| w[0] < w[1]),
                        "shard {index}/{total} for size={size} broke sort order"
                    );

                    // Zero duplicates / overlap across shards.
                    for item in slice {
                        assert!(
                            seen.insert(item),
                            "duplicate item {item} in shard {index}/{total} for size={size}"
                        );
                    }
                }

                // Exact 100% coverage with zero drops.
                let expected: BTreeSet<usize> = items.iter().copied().collect();
                assert_eq!(
                    seen, expected,
                    "shard union mismatch for size={size}, total={total}"
                );

                // Balanced shard sizes (max - min <= 1).
                assert!(
                    max_len - min_len <= 1,
                    "unbalanced shards for size={size}, total={total}: min={min_len}, max={max_len}"
                );
            }

            // Single shard 1/1 equals the full input verbatim.
            assert_eq!(
                select_shard(&items, ShardSpec { index: 1, total: 1 }),
                items
            );
        }
    }

    #[test]
    fn parse_list_flag_handles_truthy_falsy_and_invalid_values() {
        for falsy in [
            None,
            Some(""),
            Some("  "),
            Some("0"),
            Some("false"),
            Some("FALSE"),
            Some("no"),
            Some("off"),
        ] {
            assert_eq!(
                parse_list_flag(falsy),
                Ok(false),
                "expected PYRUST_PARITY_LIST={falsy:?} to disable list mode"
            );
        }
        for truthy in [
            Some("1"),
            Some("true"),
            Some("TRUE"),
            Some("yes"),
            Some("Yes"),
            Some("on"),
            Some(" 1 "),
        ] {
            assert_eq!(
                parse_list_flag(truthy),
                Ok(true),
                "expected PYRUST_PARITY_LIST={truthy:?} to enable list mode"
            );
        }
        for invalid in ["2", "maybe", "tru", "-1"] {
            let err = parse_list_flag(Some(invalid))
                .expect_err(&format!("expected PYRUST_PARITY_LIST={invalid:?} to fail"));
            assert!(
                err.contains("PYRUST_PARITY_LIST"),
                "error for {invalid:?} should name PYRUST_PARITY_LIST: {err}"
            );
        }
    }

    #[test]
    fn select_fixtures_preserves_default_and_applies_filter_before_shard() {
        let root = PathBuf::from("repo");
        let discovered = vec![
            root.join("tests")
                .join("cases")
                .join("vm")
                .join("test_z.py"),
            root.join("tests")
                .join("cases")
                .join("arithmetic")
                .join("test_b.py"),
            root.join("tests")
                .join("cases")
                .join("arithmetic")
                .join("test_a.py"),
            root.join("tests")
                .join("cases")
                .join("arithmetic")
                .join("test_c.py"),
        ];

        // Default (no filter, no shard): all items in stable sorted order.
        let all = select_fixtures(&root, &discovered, None, None).unwrap();
        let all_rel: Vec<String> = all
            .iter()
            .map(|p| normalize_relative_path(&root, p))
            .collect();
        assert_eq!(
            all_rel,
            vec![
                "tests/cases/arithmetic/test_a.py",
                "tests/cases/arithmetic/test_b.py",
                "tests/cases/arithmetic/test_c.py",
                "tests/cases/vm/test_z.py",
            ]
        );

        // Filter applies BEFORE sharding (including POSIX-style path substring).
        let shard1 = select_fixtures(
            &root,
            &discovered,
            Some("arithmetic/"),
            Some(ShardSpec { index: 1, total: 2 }),
        )
        .unwrap();
        let shard2 = select_fixtures(
            &root,
            &discovered,
            Some("arithmetic/"),
            Some(ShardSpec { index: 2, total: 2 }),
        )
        .unwrap();
        let rel1: Vec<String> = shard1
            .iter()
            .map(|p| normalize_relative_path(&root, p))
            .collect();
        let rel2: Vec<String> = shard2
            .iter()
            .map(|p| normalize_relative_path(&root, p))
            .collect();
        assert_eq!(
            rel1,
            vec![
                "tests/cases/arithmetic/test_a.py",
                "tests/cases/arithmetic/test_c.py",
            ]
        );
        assert_eq!(rel2, vec!["tests/cases/arithmetic/test_b.py"]);

        // Trailing shard past filtered count yields empty list cleanly (no error).
        let empty_shard = select_fixtures(
            &root,
            &discovered,
            Some("vm/"),
            Some(ShardSpec { index: 2, total: 2 }),
        )
        .unwrap();
        assert!(empty_shard.is_empty());

        // Filter matching nothing returns an error.
        let err = select_fixtures(&root, &discovered, Some("nonexistent_xyz"), None).unwrap_err();
        assert!(err.contains("PYRUST_PARITY_FILTER=nonexistent_xyz"));
    }

    #[test]
    fn format_list_output_formats_paths_and_summary_footer() {
        let selected = vec![
            "tests/cases/arithmetic/test_a.py".to_string(),
            "tests/cases/vm/test_z.py".to_string(),
        ];
        assert_eq!(
            format_list_output(&selected, 10, None, None),
            "tests/cases/arithmetic/test_a.py\ntests/cases/vm/test_z.py\n# listed 2 of 10 parity fixture(s)\n"
        );
        assert_eq!(
            format_list_output(
                &selected,
                10,
                Some("arith"),
                Some(ShardSpec { index: 1, total: 4 })
            ),
            "tests/cases/arithmetic/test_a.py\ntests/cases/vm/test_z.py\n# listed 2 of 10 parity fixture(s) (filter=\"arith\", shard 1/4)\n"
        );
    }
}
