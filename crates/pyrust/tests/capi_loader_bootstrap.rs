//! Phase 0C (#4357): extension-module import guard and `pyrust_capi` shim
//! bootstrap, driven through the `pyrust` binary (real extensions: `capi_abi3_e2e`).
//!
//! The always-on test pins the default build (feature `capi` off). The rest run
//! with `--features capi` and need `pyrust_capi` (and, on Windows,
//! `python3.dll`) next to the binary or in `PYRUST_CAPI_SHIM_DIR`:
//! `cargo build -p pyrust-capi-shim -p pyrust-capi-python3` first.

#[allow(dead_code)]
#[path = "capi_support/synth.rs"]
mod synth;

use std::path::{Path, PathBuf};
use std::process::Command;

/// Drives both import entry points with `ext_path` and prints one line each:
/// `<entry>: <ImportError.name> <path matches> <message>`.
const SCRIPT: &str = r#"
import _imp, importlib.machinery as m, importlib.util, sys
path = sys.argv[1]
loader = m.ExtensionFileLoader("ext_mod", path)
spec = importlib.util.spec_from_file_location("ext_mod", path, loader=loader)
for label, call in (("loader", lambda: loader.create_module(spec)), ("imp", lambda: _imp.create_dynamic(spec))):
    try:
        call()
        print(label + ": no error")
    except ImportError as e:
        print(label + ":", e.name, e.path == path, e.msg)
"#;

fn run(test: &str, file_name: &str, image: &[u8], shim_dir: Option<&str>) -> String {
    stdout_of(run_in(test, file_name, |ext| {
        std::fs::write(ext, image).unwrap();
        shim_dir.map(PathBuf::from)
    }))
}

fn stdout_of(out: std::process::Output) -> String {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n")
}

/// Like [`run`], with `setup` creating the extension at the path it is given
/// (and anything beside it) and returning the `PYRUST_CAPI_SHIM_DIR` to use.
fn run_in(
    test: &str,
    file_name: &str,
    setup: impl FnOnce(&Path) -> Option<PathBuf>,
) -> std::process::Output {
    let dir: PathBuf =
        std::env::temp_dir().join(format!("pyrust_capi_p0c_{}_{test}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let ext = dir.join(file_name);
    let shim_dir = setup(&ext);
    std::fs::write(dir.join("probe.py"), SCRIPT).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_pyrust"));
    cmd.arg(dir.join("probe.py")).arg(&ext);
    if let Some(d) = &shim_dir {
        cmd.env("PYRUST_CAPI_SHIM_DIR", d);
    }
    let out = cmd.output().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    out
}

fn ext_name() -> &'static str {
    if cfg!(windows) {
        "ext_mod.pyd"
    } else {
        "ext_mod.so"
    }
}

fn lines(out: &str) -> Vec<&str> {
    let l: Vec<_> = out.lines().collect();
    assert_eq!(l.len(), 2, "{out}");
    assert!(
        l[0].starts_with("loader: ext_mod True ") && l[1].starts_with("imp: ext_mod True "),
        "{out}"
    );
    l
}

#[test]
fn extension_entry_points_raise_import_error() {
    let out = run("always_on", ext_name(), b"not a binary", None);
    let expected = if cfg!(feature = "capi") {
        "not a PE, ELF or Mach-O file"
    } else {
        "extension module loading is not supported for 'ext_mod'"
    };
    for line in lines(&out) {
        assert!(line.contains(expected), "{line}");
    }
}

#[cfg(feature = "capi")]
mod capi {
    use super::*;

    /// Compiles `src` into the cdylib `out` with the compiler that builds this
    /// test (a stand-in binary for what no fixture provides).
    fn rustc_cdylib(src: &str, out: &Path) {
        let rs = out.with_extension("rs");
        std::fs::write(&rs, src).unwrap();
        let status = Command::new(std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into()))
            .args([
                "--edition",
                "2021",
                "--crate-type",
                "cdylib",
                "--crate-name",
                "fake",
            ])
            .arg("-o")
            .arg(out)
            .arg(&rs)
            .status()
            .expect("cannot run rustc");
        assert!(status.success(), "rustc failed for {}", out.display());
    }

    fn assert_all(out: &str, needles: &[&str]) {
        for line in lines(out) {
            for n in needles {
                assert!(line.contains(n), "{n:?} missing from {line}");
            }
        }
    }

    #[test]
    fn rejects_versioned_python_runtime_before_loading() {
        for (test, image, runtime) in [
            (
                "pe312",
                synth::pe64(&["KERNEL32.dll", "python312.dll"]),
                "python312.dll",
            ),
            (
                "pe311",
                synth::pe64(&["PYTHON311.dll", "python3.dll"]),
                "python311.dll",
            ),
            (
                "elf312",
                synth::elf64(&["libc.so.6", "libpython3.12.so.1.0"]),
                "libpython3.12.so.1.0",
            ),
        ] {
            let out = run(test, ext_name(), &image, None);
            assert_all(
                &out,
                &[
                    "cannot load extension module 'ext_mod'",
                    runtime,
                    "stable ABI (abi3)",
                ],
            );
        }
    }

    #[test]
    fn rejects_truncated_images() {
        let pe = synth::pe64(&["python3.dll"]);
        let out = run("truncated", ext_name(), &pe[..pe.len() - 4], None);
        assert_all(&out, &["malformed or truncated PE file"]);
    }

    #[test]
    fn abi3_candidates_bootstrap_the_shim_then_fail_in_the_os_loader() {
        // These images are not loadable binaries: the error must come from the
        // OS loader on the extension itself, which only happens once the real
        // shim has loaded and accepted the host vtable (its own failures name
        // the shim library).
        for (test, image) in [
            ("pe_abi3", synth::pe64(&["python3.dll"])),
            ("elf_abi3", synth::elf64(&[])),
        ] {
            let out = run(test, ext_name(), &image, None);
            assert_all(
                &out,
                &["cannot load extension module 'ext_mod'", ext_name()],
            );
            assert!(
                !out.contains("pyrust_capi.") && !out.contains("libpyrust_capi"),
                "{out}"
            );
            // The shim's own refusals (version skew, vtable rejection) must not
            // be what ended the import.
            assert!(
                !out.contains("ABI mismatch") && !out.contains("rejected the host vtable"),
                "{out}"
            );
        }
    }

    #[test]
    fn missing_shim_is_an_import_error_not_a_crash() {
        let missing = Path::new("definitely").join("missing");
        let out = run(
            "no_shim",
            ext_name(),
            &synth::elf64(&[]),
            Some(missing.to_str().unwrap()),
        );
        assert_all(
            &out,
            &["cannot load extension module 'ext_mod'", "cannot load"],
        );
    }

    /// A shim that accepts the host but reports another vtable length is refused
    /// (and the refusal is what ends the import).
    #[test]
    fn shim_with_a_mismatched_vtable_length_is_refused() {
        let abi = include_str!("../../pyrust-capi-shim/src/abi.rs");
        let version: u32 = abi
            .split("SHIM_ABI_VERSION: u32 = ")
            .nth(1)
            .and_then(|r| r.split(';').next())
            .and_then(|n| n.parse().ok())
            .expect("SHIM_ABI_VERSION in abi.rs");
        let fake = format!(
            "#[repr(C)] pub struct Data {{ abi_version: u32, vtable_len: u32 }}
             static DATA: Data = Data {{ abi_version: {version}, vtable_len: 0 }};
             #[no_mangle] pub extern \"C\" fn pyrust_capi_init(_host: *const u8) -> *const Data {{ &DATA }}"
        );
        let out = stdout_of(run_in("fake_shim", ext_name(), |ext| {
            std::fs::write(ext, synth::elf64(&[])).unwrap();
            let dir = ext.parent().unwrap();
            let shim = dir.join(if cfg!(windows) {
                "pyrust_capi.dll"
            } else if cfg!(target_os = "macos") {
                "libpyrust_capi.dylib"
            } else {
                "libpyrust_capi.so"
            });
            rustc_cdylib(&fake, &shim);
            if cfg!(windows) {
                std::fs::copy(&shim, dir.join("python3.dll")).unwrap();
            }
            Some(dir.to_path_buf())
        }));
        assert_all(
            &out,
            &["cannot load extension module 'ext_mod'", "ABI mismatch"],
        );
    }

    /// An extension's own dependencies are searched for beside it (not only on
    /// the process search path).
    #[cfg(windows)]
    #[test]
    fn extension_dependency_next_to_it_is_found() {
        let out = run_in("dll_dep", "ext_mod.pyd", |ext| {
            let dir = ext.parent().unwrap();
            rustc_cdylib(
                "#[no_mangle] pub extern \"C\" fn dep_value() -> i32 { 7 }",
                &dir.join("pyrust_dep.dll"),
            );
            rustc_cdylib(
                "#[link(name = \"pyrust_dep\", kind = \"raw-dylib\")]
                 extern \"C\" { fn dep_value() -> i32; }
                 #[no_mangle] pub extern \"C\" fn PyInit_ext_mod() -> *mut u8 {
                     unsafe { dep_value() };
                     std::ptr::null_mut()
                 }",
                ext,
            );
            None
        });
        // Loading succeeded: the failure is the extension's own NULL return.
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{stderr}");
        assert!(stderr.contains("PyInit_ext_mod returned NULL"), "{stderr}");
    }
}
