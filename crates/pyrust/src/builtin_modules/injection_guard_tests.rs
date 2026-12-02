//! Regression guard (#3707): every stdlib module is 100% native Rust.
//!
//! The Python-source injection machinery (`*_py.py` bodies, the `@inject`
//! entry marker, `inject_python_members`, `post_load_inject`, embedded
//! `*_PY_SOURCE` constants) has been removed.  These tests fail if any of it
//! reappears under `crates/pyrust/src/`.

use std::path::{Path, PathBuf};

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("source directory must be readable") {
        let path = entry.expect("source entry must be readable").path();
        if path.is_dir() {
            walk(&path, out);
        } else {
            out.push(path);
        }
    }
}

fn src_files() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    walk(&root, &mut files);
    files
}

#[test]
fn no_python_source_files_under_src() {
    let offenders: Vec<_> = src_files()
        .into_iter()
        .filter(|path| path.extension().is_some_and(|extension| extension == "py"))
        .collect();
    assert!(
        offenders.is_empty(),
        "stdlib modules must be native Rust; remove the Python source file(s) under \
         crates/pyrust/src/ (no `*_py.py` injection): {offenders:?}"
    );
}

#[test]
fn injection_machinery_stays_removed() {
    // The needles are assembled here so this file never matches itself.
    let needles = [
        ["@", "inject"].concat(),
        ["inject_python", "_members"].concat(),
        ["post_load", "_inject"].concat(),
        ["pyrust_builtin_mod", "_inject"].concat(),
        ["_PY", "_SOURCE"].concat(),
        ["_py", ".py"].concat(),
    ];
    let guard = Path::new(file!())
        .file_name()
        .expect("guard test file has a name")
        .to_owned();
    let bodies_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/builtin_modules");
    for path in src_files() {
        if !path.starts_with(&bodies_root)
            || path.extension().is_none_or(|extension| extension != "rs")
            || path.file_name() == Some(guard.as_os_str())
        {
            continue;
        }
        let source = std::fs::read_to_string(&path).expect("source must be readable");
        for needle in &needles {
            assert!(
                !source.contains(needle.as_str()),
                "{} reintroduces removed Python-source injection machinery (`{needle}`)",
                path.display()
            );
        }
        let embeds_python = source.lines().any(|line| {
            line.contains(["include", "_str!("].concat().as_str()) && line.contains(".py\"")
        });
        assert!(
            !embeds_python,
            "{} embeds Python source via include_str!; stdlib modules must be native Rust",
            path.display()
        );
    }
}
