//! CPython 3.12 and PyRust share `sys.implementation.cache_tag`, so they share
//! `__pycache__` file names. A `.pyc` must therefore be stale to the other
//! interpreter: CPython would run PyRust's placeholder `co_code` (a crash) and
//! PyRust cannot run CPython's bytecode. The magic number tells them apart.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs, process};

const CPYTHON_MAGIC: [u8; 4] = [0xcb, 0x0d, 0x0d, 0x0a];

/// A scratch directory holding `m.py` (`VALUE = 7`), removed on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = env::temp_dir().join(format!("pyrust_pyc_4343_{name}_{}", process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        fs::write(dir.join("m.py"), "VALUE = 7\n").expect("write source");
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run(dir: &Path, code: &str) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_pyrust"))
        .current_dir(dir)
        .args(["-c", code])
        .output()
        .expect("run pyrust");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .replace("\r\n", "\n")
}

#[test]
fn compiled_pyc_does_not_carry_cpythons_magic() {
    let dir = Scratch::new("compiled");
    let out = run(
        &dir.0,
        "import importlib.util, py_compile\n\
         pyc = py_compile.compile('m.py')\n\
         magic = open(pyc, 'rb').read(4)\n\
         print(magic != b'\\xcb\\r\\r\\n', magic == importlib.util.MAGIC_NUMBER)",
    );
    assert_eq!(out, "True True");
}

/// `magic` heads a `.pyc` whose payload PyRust cannot run (garbage stands in
/// for it): the loader must treat it as stale and compile `m.py` instead.
fn stale_pyc_is_recompiled(name: &str, magic: [u8; 4]) {
    let dir = Scratch::new(name);
    let cache = dir.0.join("__pycache__");
    fs::create_dir(&cache).expect("mkdir");
    let mut pyc = magic.to_vec();
    pyc.extend_from_slice(&[0; 12]);
    pyc.extend_from_slice(b"not PyRust bytecode");
    fs::write(cache.join("m.cpython-312.pyc"), pyc).expect("write pyc");
    let out = run(
        &dir.0,
        "import importlib.machinery as machinery\n\
         loader = machinery.SourceFileLoader('m', 'm.py')\n\
         namespace = {}\n\
         exec(loader.get_code('m'), namespace)\n\
         print(namespace['VALUE'])",
    );
    assert_eq!(out, "7");
}

#[test]
fn pyc_with_cpythons_magic_is_stale_and_recompiled() {
    stale_pyc_is_recompiled("stale", CPYTHON_MAGIC);
}

/// PyRust's own earlier magic (`PR`), whose `.pyc`s lack the code payload.
#[test]
fn pyc_with_a_retired_pyrust_magic_is_stale_and_recompiled() {
    stale_pyc_is_recompiled("retired", *b"PR\r\n");
}
