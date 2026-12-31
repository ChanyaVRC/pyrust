//! CPython 3.12.3 differential parity and Startup Diet tests for PyRust v22
//! Wave 2 Unit U5 (`#4378`):
//! - `json.loads` borrowed `FxHashMap<Cow<'a, str>, Value>` key memo and `memchr2` `scanstring_c`
//! - `re.Pattern.finditer` `DirectNativeMethod` fast lane, widened `Regs` (`SmallVec<_; 8>`),
//!   and single-TLS `wrap_match`

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

fn apply_no_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    #[cfg(not(windows))]
    {
        let _ = cmd;
    }
}

fn pyrust_bin() -> PathBuf {
    PathBuf::from(
        env::var("CARGO_BIN_EXE_pyrust")
            .expect("CARGO_BIN_EXE_pyrust is not set; run with cargo test"),
    )
}

fn is_python_312(exe: &Path) -> bool {
    let mut cmd = Command::new(exe);
    apply_no_window(&mut cmd);
    cmd.args([
        "-c",
        "import sys; raise SystemExit(0 if sys.version_info[:2] == (3, 12) else 1)",
    ]);
    cmd.output().is_ok_and(|o| o.status.success())
}

fn find_cpython_312() -> PathBuf {
    if let Some(python) = env::var_os("PYRUST_PYTHON") {
        let p = PathBuf::from(python);
        if is_python_312(&p) {
            return p;
        }
    }
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    if let Some(root) = manifest_dir.parent().and_then(Path::parent) {
        for rel in [".venv/bin/python", ".venv/Scripts/python.exe"] {
            let p = root.join(rel);
            if p.exists() && is_python_312(&p) {
                return p;
            }
        }
    }
    #[cfg(windows)]
    {
        let uv_py = PathBuf::from(
            r"C:\Users\alice\AppData\Roaming\uv\python\cpython-3.12.3-windows-x86_64-none\python.exe",
        );
        if uv_py.exists() && is_python_312(&uv_py) {
            return uv_py;
        }
    }
    let candidates: &[&str] = if cfg!(windows) {
        &["python3.12", "python", "py"]
    } else {
        &["python3.12", "python3"]
    };
    for candidate in candidates {
        let p = PathBuf::from(candidate);
        if is_python_312(&p) {
            return p;
        }
    }
    panic!("CPython 3.12 interpreter not found; set PYRUST_PYTHON");
}

fn run_script(exe: &Path, script: &str) -> (String, String) {
    let mut cmd = Command::new(exe);
    apply_no_window(&mut cmd);
    cmd.env("PYTHONHASHSEED", "0").args(["-c", script]);
    let output = cmd
        .output()
        .unwrap_or_else(|e| panic!("failed to run {}: {e}", exe.display()));
    let stdout = String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n");
    let stderr = String::from_utf8_lossy(&output.stderr).replace("\r\n", "\n");
    assert!(
        output.status.success(),
        "{} exited with {:?}\nstdout:\n{stdout}\nstderr:\n{stderr}",
        exe.display(),
        output.status.code(),
    );
    (stdout, stderr)
}

fn assert_differential_parity(script: &str) {
    let cpython = find_cpython_312();
    let pyrust = pyrust_bin();
    let (cpy_out, cpy_err) = run_script(&cpython, script);
    let (pyr_out, pyr_err) = run_script(&pyrust, script);
    assert_eq!(
        pyr_out,
        cpy_out,
        "stdout mismatch vs CPython 3.12 ({})",
        cpython.display()
    );
    assert_eq!(
        pyr_err,
        cpy_err,
        "stderr mismatch vs CPython 3.12 ({})",
        cpython.display()
    );
}

#[test]
fn json_loads_key_memo_and_scanstring_differential_parity() {
    let script = r#"
import _json
import json
import sys


def show_json(label, s, **kw):
    try:
        val = json.loads(s, **kw)
        print(f"{label}:OK:{val!r}")
    except json.JSONDecodeError as exc:
        print(f"{label}:JDE:{exc.msg!r}:{exc.pos}:{exc.lineno}:{exc.colno}")
    except BaseException as exc:
        print(f"{label}:{type(exc).__name__}:{exc}")


# 1. Key-interning object identity (unescaped, escaped cross-order, nested).
d = json.loads('[{"k": 1, "long_key_name": 2}, {"k": 3, "long_key_name": 4}]')
k0 = list(d[0])
k1 = list(d[1])
print("intern_plain:", k0[0] is k1[0], k0[1] is k1[1])

d_cross1 = json.loads('[{"k": 1}, {"\\u006b": 2}]')
d_cross2 = json.loads('[{"\\u006b": 1}, {"k": 2}]')
print("intern_cross1:", list(d_cross1[0])[0] is list(d_cross1[1])[0])
print("intern_cross2:", list(d_cross2[0])[0] is list(d_cross2[1])[0])

d_nested = json.loads('{"outer": {"alpha": [{"beta": 1}, {"beta": 2}], "gamma": {"alpha": 3, "beta": 4}}}')
alpha1 = list(d_nested["outer"])[0]
alpha2 = list(d_nested["outer"]["gamma"])[0]
beta1 = list(d_nested["outer"]["alpha"][0])[0]
beta2 = list(d_nested["outer"]["alpha"][1])[0]
beta3 = list(d_nested["outer"]["gamma"])[1]
print("intern_nested:", alpha1 is alpha2, beta1 is beta2, beta2 is beta3)

# 2. Escaped keys and string values (including surrogate pairs and invalid escapes).
for idx, raw in enumerate([
    '{"a\\nb": 1, "c\\td": 2, "e\\"f": 3, "g\\\\h": 4, "i\\/j": 5, "k\\bl": 6, "m\\fn": 7, "o\\rp": 8}',
    '{"\\u00e9": "\\u00e9", "\\ud83d\\ude00": "\\ud83d\\ude00"}',
    '"\\ud83d\\u0041"',
    '"\\ud800"',
    '"\\udc00"',
    '"\\x"',
    '"\\u12"',
    '"\\u123g"',
    '"\\',
    '"abc\\',
    '"\\ud83d\\u123g"',
    '"\\ud83d\\u12"',
    '"',
    '"unterminated',
    '"plain_long_string_' + ('x' * 128) + '"',
]):
    show_json(f"esc_{idx}", raw)
    if raw.startswith('"'):
        show_json(f"esc_{idx}_nonstrict", raw, strict=False)

# 3. strict=True vs strict=False across all control bytes 0x00..=0x1f and boundary 0x20.
for cp in range(0x21):
    ch = chr(cp)
    for tag, doc in [
        ("start", f'"{ch}"'),
        ("mid", f'{{"k": "ab{ch}cd"}}'),
        ("after_esc", f'"a\\nb{ch}c"'),
        ("unterm_start", f'"{ch}'),
        ("unterm_mid", f'"abc{ch}'),
        ("utf8_prefix", f'"\u00e9\u4e2d\U0001f600{ch}"'),
        ("utf8_unterm", f'"\u00e9\u4e2d{ch}'),
        ("multiline", f'[\n  "line1",\n  "ab{ch}cd"\n]'),
    ]:
        show_json(f"ctrl_{cp:02x}_{tag}_T", doc, strict=True)
        show_json(f"ctrl_{cp:02x}_{tag}_F", doc, strict=False)

# 4. Direct _json.scanstring checks (non-zero end, control bytes, escapes, out-of-bounds).
for label, s, end, strict in [
    ("basic", '  "hello" rest', 3, True),
    ("esc", 'x"a\\n\\u0041b"y', 2, True),
    ("ctrl_T", 'x"ab\x07c"', 2, True),
    ("ctrl_F", 'x"ab\x07c"', 2, False),
    ("unterm_ctrl_T", '"\u00e9\x1f', 1, True),
    ("unterm_ctrl_F", '"\u00e9\x1f', 1, False),
    ("utf8_pos", '"\u00e9\u4e2d"!', 1, True),
    ("oob_neg", '"a"', -1, True),
    ("oob_high", '"a"', 4, True),
    ("end_at_len", '"a"', 3, True),
]:
    try:
        res = _json.scanstring(s, end, strict)
        print(f"scan_{label}:OK:{res!r}")
    except json.JSONDecodeError as exc:
        print(f"scan_{label}:JDE:{exc.msg!r}:{exc.pos}:{exc.lineno}:{exc.colno}")
    except BaseException as exc:
        print(f"scan_{label}:{type(exc).__name__}:{exc}")

# 5. Hooks: object_hook, object_pairs_hook, parse_float, parse_int, parse_constant.
seen_keys = []
def pairs_hook(pairs):
    for k, _ in pairs:
        seen_keys.append(k)
    return pairs

p_res = json.loads('[{"dup": 1, "dup": 2}, {"dup": 3}]', object_pairs_hook=pairs_hook)
print("pairs_hook:", p_res, seen_keys[0] is seen_keys[1], seen_keys[1] is seen_keys[2])

oh_res = json.loads('[{"x": 1}, {"x": 2}]', object_hook=lambda d: ("obj", sorted(d.items())))
print("object_hook:", oh_res)

const_res = json.loads(
    '{"i": 42, "f": 3.5, "nan": NaN, "inf": Infinity, "ninf": -Infinity}',
    parse_int=lambda s: ("I", s),
    parse_float=lambda s: ("F", s),
    parse_constant=lambda s: ("C", s),
)
print("parse_hooks:", const_res)

# 6. MAX_NESTING recursion limit (both arrays and objects).
for label, opener, closer in [("arr", "[", "]"), ("obj_wrap", '{"a":', "}")]:
    try:
        json.loads(opener * 1500 + "1" + closer * 1500)
        print(f"nest_{label}:OK")
    except RecursionError as exc:
        print(f"nest_{label}:RecursionError:{type(exc).__name__}")
    except BaseException as exc:
        print(f"nest_{label}:{type(exc).__name__}:{exc}")
"#;
    assert_differential_parity(script);
}
