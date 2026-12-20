//! Pure-filesystem lint over `tests/cases/` (issue #4254).
//!
//! `parity_compare` only discovers `test_*.py`, so a misnamed fixture is
//! silently never executed. These checks keep the fixture tree honest.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// Floor for the number of discovered `test_*.py` fixtures. Raise it when
/// fixtures are added; it only exists to catch accidental mass drops.
const MIN_FIXTURE_COUNT: usize = 2180;

fn cases_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cases")
}

fn walk(dir: &Path, files: &mut Vec<PathBuf>) {
    let entries = fs::read_dir(dir).unwrap_or_else(|e| panic!("read_dir {}: {e}", dir.display()));
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk(&path, files);
        } else {
            files.push(path);
        }
    }
}

fn all_files() -> Vec<PathBuf> {
    let mut files = Vec::new();
    walk(&cases_dir(), &mut files);
    files
}

fn file_name(path: &Path) -> &str {
    path.file_name().and_then(|s| s.to_str()).unwrap_or("")
}

#[test]
fn every_py_fixture_is_test_or_helper() {
    let bad: Vec<String> = all_files()
        .iter()
        .filter(|p| file_name(p).ends_with(".py"))
        .filter(|p| !file_name(p).starts_with("test_") && !file_name(p).starts_with('_'))
        .map(|p| p.display().to_string())
        .collect();
    assert!(
        bad.is_empty(),
        "orphan .py files (never run by parity_compare; rename to test_*.py, or _*.py for helpers):\n{}",
        bad.join("\n")
    );
}

/// Directory names listed as backticked `name/` entries in the README
/// "Directory taxonomy" section.
fn documented_dirs() -> BTreeSet<String> {
    let readme = fs::read_to_string(cases_dir().join("README.md")).expect("read cases/README.md");
    let section = readme
        .split("## Directory taxonomy")
        .nth(1)
        .expect("README.md has a `## Directory taxonomy` section");
    let section = section.split("\n## ").next().unwrap_or(section);
    let mut dirs = BTreeSet::new();
    for chunk in section.split('`').skip(1).step_by(2) {
        if let Some(name) = chunk.strip_suffix('/') {
            dirs.insert(name.to_string());
        }
    }
    dirs
}

#[test]
fn every_top_level_dir_is_in_documented_taxonomy() {
    let documented = documented_dirs();
    assert!(
        !documented.is_empty(),
        "no taxonomy entries parsed from README.md"
    );
    let undocumented: Vec<String> = fs::read_dir(cases_dir())
        .expect("read cases dir")
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| !documented.contains(n))
        .collect();
    assert!(
        undocumented.is_empty(),
        "top-level fixture dirs missing from the README.md taxonomy: {undocumented:?}"
    );
}

#[test]
fn fixture_count_meets_floor() {
    let count = all_files()
        .iter()
        .filter(|p| file_name(p).starts_with("test_") && file_name(p).ends_with(".py"))
        .count();
    assert!(
        count >= MIN_FIXTURE_COUNT,
        "only {count} test_*.py fixtures found, expected at least {MIN_FIXTURE_COUNT}"
    );
}
