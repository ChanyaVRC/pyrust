//! `pyrust -m <module>` for modules inside a `.zip` archive on `PYTHONPATH`
//! (`foo`, a package with `__main__`, `pkg.sub`). Expected output was taken
//! from CPython 3.12.3.

use std::env;
use std::path::{MAIN_SEPARATOR, MAIN_SEPARATOR_STR, Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct Fixture {
    dir: PathBuf,
    zip: String,
}

impl Fixture {
    fn new() -> Self {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = env::temp_dir().join(format!("pyrust_mzip_{}_{n}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create temporary test directory");
        let zip = dir.join("a.zip").to_string_lossy().into_owned();
        let build = r#"
import sys, zipfile
with zipfile.ZipFile(sys.argv[1], 'w') as z:
    z.writestr('foo.py', 'import sys\nprint("foo", __name__, repr(__package__), __spec__.name, type(__loader__).__name__, __file__, sys.argv[0] == __file__, sys.argv[1:])\n')
    z.writestr('pkg/__init__.py', 'print("pkg init")\n')
    z.writestr('pkg/__main__.py', 'import sys\nprint("pkg main", __name__, repr(__package__), __spec__.name, __file__, sys.argv[0] == __file__, sys.argv[1:])\n')
    z.writestr('pkg/sub.py', 'from . import x\nprint("pkg.sub", __package__, x.v)\n')
    z.writestr('pkg/x.py', 'v = 1\n')
    z.writestr('nomain/__init__.py', '')
    z.writestr('bad.py', '1 / 0\n')
"#;
        let out = Command::new(env!("CARGO_BIN_EXE_pyrust"))
            .args(["-c", build, &zip])
            .output()
            .expect("build the archive");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        Self { dir, zip }
    }

    fn m(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_pyrust"))
            .current_dir(&self.dir)
            .env("PYTHONPATH", &self.zip)
            .arg("-m")
            .args(args)
            .output()
            .expect("run pyrust")
    }

    /// `<archive>/<member>` with the platform separator, as CPython spells it.
    fn member(&self, member: &str) -> String {
        format!(
            "{}{MAIN_SEPARATOR}{}",
            self.zip,
            member.replace('/', MAIN_SEPARATOR_STR)
        )
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(Path::new(&self.dir));
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).replace("\r\n", "\n")
}

#[test]
fn module_in_archive_runs_as_main_with_zipimporter_metadata() {
    let fx = Fixture::new();
    let out = fx.m(&["foo", "a", "b"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let origin = fx.member("foo.py");
    assert_eq!(
        text(&out.stdout),
        format!("foo __main__ '' foo zipimporter {origin} True ['a', 'b']\n")
    );
}

#[test]
fn package_main_and_submodule_in_archive_run_with_their_package() {
    let fx = Fixture::new();
    let out = fx.m(&["pkg", "a"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let main = fx.member("pkg/__main__.py");
    assert_eq!(
        text(&out.stdout),
        format!("pkg init\npkg main __main__ 'pkg' pkg.__main__ {main} True ['a']\n")
    );

    let out = fx.m(&["pkg.sub"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(text(&out.stdout), "pkg init\npkg.sub pkg 1\n");
}

#[test]
fn archive_errors_match_cpython() {
    let fx = Fixture::new();
    let out = fx.m(&["nomain"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stderr).contains(
            "No module named nomain.__main__; 'nomain' is a package and cannot be directly executed"
        ),
        "{}",
        text(&out.stderr)
    );

    let out = fx.m(&["missing"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out.stderr).contains("No module named missing"));

    let out = fx.m(&["bad"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out.stderr).contains("ZeroDivisionError: division by zero"));
}
