//! Phase 1A (#4359): real compiled C `abi3` extensions imported by the `pyrust`
//! binary (feature `capi`), compared with CPython 3.12 running the same driver
//! script against the same binary.
//!
//! Needs a C compiler, CPython 3.12 headers (from `PYRUST_PYTHON`, else
//! `python3`/`python`) and, with `--features capi`, `pyrust_capi` (and on
//! Windows `python3.dll`) built next to the test binaries:
//! `cargo build -p pyrust-capi-shim -p pyrust-capi-python3` first.

use std::path::{Path, PathBuf};
use std::process::Command;

fn python() -> String {
    std::env::var("PYRUST_PYTHON")
        .unwrap_or_else(|_| if cfg!(windows) { "python" } else { "python3" }.to_string())
}

/// `(include dir, base prefix)` of a CPython 3.12.
fn python_paths() -> (PathBuf, PathBuf) {
    let out = Command::new(python())
        .args([
            "-c",
            "import sys, sysconfig; print(sys.version_info[:2] == (3, 12)); \
             print(sysconfig.get_paths()['include']); print(sys.base_prefix)",
        ])
        .output()
        .expect("cannot run python; set PYRUST_PYTHON to a CPython 3.12");
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let mut lines = text.lines();
    assert_eq!(
        lines.next(),
        Some("True"),
        "the abi3 fixtures need CPython 3.12 headers; set PYRUST_PYTHON ({text:?})"
    );
    (
        PathBuf::from(lines.next().unwrap()),
        PathBuf::from(lines.next().unwrap()),
    )
}

fn fixture(file: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/capi")
        .join(file)
}

/// The plain extension suffix of this platform.
const EXT_SUFFIX: &str = if cfg!(windows) { ".pyd" } else { ".so" };

/// Compiles `fixtures/capi/<module>.c` into `dir` as `<module><suffix>`.
fn build_extension(dir: &Path, module: &str, suffix: &str) -> PathBuf {
    let (include, prefix) = python_paths();
    let src = fixture(&format!("{module}.c"));
    let mut cmd = build_command(&include);
    let ext = dir.join(format!("{module}{suffix}"));
    #[cfg(windows)]
    cmd.current_dir(dir)
        .arg(&src)
        .arg(format!("/Fe:{}", ext.display()))
        .arg("/link")
        .arg(format!("/LIBPATH:{}", prefix.join("libs").display()))
        .arg("python3.lib");
    #[cfg(not(windows))]
    {
        let _ = prefix;
        cmd.arg(&src).arg("-o").arg(&ext);
    }
    let out = cmd.output().expect("cannot run the C compiler");
    assert!(
        out.status.success(),
        "compiling {module} failed:\n{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    ext
}

#[cfg(windows)]
fn build_command(include: &Path) -> Command {
    let target = if cfg!(target_arch = "aarch64") {
        "aarch64-pc-windows-msvc"
    } else {
        "x86_64-pc-windows-msvc"
    };
    let mut cmd = cc::windows_registry::find(target, "cl.exe").expect("MSVC cl.exe not found");
    cmd.args(["/nologo", "/LD", "/O1", "/W3"])
        .arg(format!("/I{}", include.display()));
    cmd
}

#[cfg(not(windows))]
fn build_command(include: &Path) -> Command {
    let mut cmd = Command::new(std::env::var("CC").unwrap_or_else(|_| "cc".to_string()));
    cmd.args(["-O1", "-Wall", "-Wno-unused-parameter", "-fPIC"]);
    // Extensions leave the Py* symbols undefined; the shim, loaded RTLD_GLOBAL,
    // provides them.
    if cfg!(target_os = "macos") {
        cmd.args(["-bundle", "-undefined", "dynamic_lookup"]);
    } else {
        cmd.arg("-shared");
    }
    cmd.arg(format!("-I{}", include.display()));
    cmd
}

/// Runs the driver `script` (a fixture file) with `arg`, returning stdout.
fn run(interpreter: &str, script: &Path, arg: &Path, cwd: &Path) -> String {
    let out = Command::new(interpreter)
        .arg(script)
        .arg(arg)
        .current_dir(cwd)
        .output()
        .unwrap_or_else(|e| panic!("cannot run {interpreter}: {e}"));
    assert!(
        out.status.success(),
        "{interpreter} failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n")
}

fn scratch(test: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pyrust_capi_p1a_{}_{test}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Builds `module` as `<module><suffix>`, runs `script` under PyRust and
/// CPython with `arg(ext)`; their output must be identical and end with
/// `leaks 0`.
#[cfg(feature = "capi")]
fn assert_matches_cpython(
    module: &str,
    suffix: &str,
    script: &str,
    arg: impl Fn(&Path) -> PathBuf,
) {
    let dir = scratch(&format!("{module}{}", suffix.replace('.', "_")));
    let ext = build_extension(&dir, module, suffix);
    let (script, arg) = (fixture(script), arg(&ext));
    let pyrust = run(env!("CARGO_BIN_EXE_pyrust"), &script, &arg, &dir);
    let cpython = run(&python(), &script, &arg, &dir);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(
        pyrust, cpython,
        "PyRust (left) differs from CPython (right)"
    );
    assert!(pyrust.ends_with("leaks 0\n"), "{pyrust}");
}

#[cfg(feature = "capi")]
#[test]
fn multi_phase_lim312_module_matches_cpython() {
    // `lim312.py` imports `capi_fixture_lim312` from the directory given.
    assert_matches_cpython("capi_fixture_lim312", EXT_SUFFIX, "lim312.py", |ext| {
        ext.parent().unwrap().to_path_buf()
    });
}

#[cfg(feature = "capi")]
#[test]
fn gil_release_and_interpreter_state_match_cpython() {
    assert_matches_cpython("capi_fixture_gil", EXT_SUFFIX, "gil.py", |ext| {
        ext.parent().unwrap().to_path_buf()
    });
}

/// Importing between `PyEval_SaveThread` and `PyEval_RestoreThread` is a broken
/// extension; the host stops it with a fatal error instead of racing on its tables.
#[cfg(feature = "capi")]
#[test]
fn import_without_the_gil_is_fatal() {
    let dir = scratch("import_unlocked");
    build_extension(&dir, "capi_fixture_gil", EXT_SUFFIX);
    let out = Command::new(env!("CARGO_BIN_EXE_pyrust"))
        .arg("-c")
        .arg("import sys; sys.path.insert(0, sys.argv[1]); import capi_fixture_gil as m; m.import_unlocked('json')")
        .arg(&dir)
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("Fatal Python error: C-API function called without the GIL"),
        "{stderr}"
    );
}

/// A NULL exception class is a bad argument, reported as a `SystemError` (CPython
/// has no comparable behaviour, so this one is not compared with it).
#[cfg(feature = "capi")]
#[test]
fn null_exception_class_is_a_system_error() {
    let dir = scratch("null_class");
    build_extension(&dir, "capi_fixture_misc", EXT_SUFFIX);
    let out = Command::new(env!("CARGO_BIN_EXE_pyrust"))
        .arg("-c")
        .arg(
            "import sys; sys.path.insert(0, sys.argv[1]); import capi_fixture_misc as m\n\
             try:\n    m.set_null_class()\nexcept SystemError as e:\n    print(e)",
        )
        .arg(&dir)
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(stdout.trim(), "bad argument to PyErr_SetString", "{stdout}");
}

#[cfg(feature = "capi")]
#[test]
fn import_number_encode_and_intern_match_cpython() {
    assert_matches_cpython("capi_fixture_misc", EXT_SUFFIX, "misc.py", |ext| {
        ext.parent().unwrap().to_path_buf()
    });
}

#[cfg(feature = "capi")]
#[test]
fn heap_type_and_cmethod_match_cpython() {
    assert_matches_cpython("capi_fixture_heap", EXT_SUFFIX, "heap.py", |ext| {
        ext.parent().unwrap().to_path_buf()
    });
}

/// The layouts the shim reproduces (`PyObject`, `PyTypeObject`, `PyModuleDef`,
/// `PyMethodDef`) are `CHECK`ed at compile time against the real 3.12 headers:
/// compiling the probe is the assertion.
#[test]
fn shim_object_layouts_match_cpython_headers() {
    let dir = scratch("layout");
    build_extension(&dir, "capi_layout_check", EXT_SUFFIX);
    let _ = std::fs::remove_dir_all(&dir);
}

/// `FileFinder` must pick `<name>.abi3.so` up from `sys.path` (a suffix of
/// `_imp.extension_suffixes()` on Unix and macOS, not on Windows).
#[cfg(all(feature = "capi", unix))]
#[test]
fn abi3_so_suffix_is_discovered_on_sys_path() {
    assert_matches_cpython("capi_fixture_lim312", ".abi3.so", "lim312.py", |ext| {
        ext.parent().unwrap().to_path_buf()
    });
}

#[cfg(feature = "capi")]
#[test]
fn single_phase_lim39_module_matches_cpython() {
    // `lim39.py` loads `capi_fixture_lim39` from the extension path given.
    assert_matches_cpython(
        "capi_fixture_lim39",
        EXT_SUFFIX,
        "lim39.py",
        Path::to_path_buf,
    );
}

#[cfg(not(feature = "capi"))]
#[test]
fn default_build_refuses_compiled_extension() {
    let dir = scratch("default");
    build_extension(&dir, "capi_fixture_lim312", EXT_SUFFIX);
    let probe = dir.join("probe.py");
    std::fs::write(
        &probe,
        "import sys\nsys.path.insert(0, sys.argv[1])\n\
         try:\n    import capi_fixture_lim312\nexcept ImportError as e:\n    \
         print(type(e).__name__, e.name, e.msg)\n",
    )
    .unwrap();
    let out = run(env!("CARGO_BIN_EXE_pyrust"), &probe, &dir, &dir);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(
        out.trim(),
        "ImportError capi_fixture_lim312 extension module loading is not supported for 'capi_fixture_lim312'"
    );
}
