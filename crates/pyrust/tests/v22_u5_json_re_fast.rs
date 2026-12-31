//! CPython 3.12.3 differential parity and Startup Diet tests for PyRust v22
//! Wave 2 Unit U5 (`#4378`):
//! - `json.loads` borrowed `FxHashMap<Cow<'a, str>, Value>` key memo and `memchr2` `scanstring_c`
//! - `re.Pattern.finditer` `DirectNativeMethod` fast lane, widened `Regs` (`SmallVec<_; 8>`),
//!   and single-TLS `wrap_match`

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

const STATS_ENV_VAR: &str = "PYRUST_REGISTRY_STATS";
const STATS_PREFIX: &str = "pyrust-registry: ";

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
    cmd.env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONUTF8", "1")
        .args([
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
    cmd.env("PYTHONHASHSEED", "0")
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONUTF8", "1")
        .args(["-c", script]);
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

fn run_registry_stats(args: &[&str]) -> (usize, usize, usize) {
    let mut cmd = Command::new(pyrust_bin());
    apply_no_window(&mut cmd);
    cmd.env(STATS_ENV_VAR, "1")
        .env("PYTHONHASHSEED", "0")
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONUTF8", "1")
        .args(args);
    let output = cmd.output().expect("run pyrust with PYRUST_REGISTRY_STATS");
    let stderr = String::from_utf8_lossy(&output.stderr).replace("\r\n", "\n");
    assert!(
        output.status.success(),
        "pyrust {args:?} failed:\nstderr:\n{stderr}"
    );
    let line = stderr
        .lines()
        .find_map(|ln| ln.strip_prefix(STATS_PREFIX))
        .unwrap_or_else(|| panic!("no registry stats line for {args:?}:\n{stderr}"));
    let parse_count = |key: &str| -> usize {
        line.split(' ')
            .find_map(|part| part.strip_prefix(key)?.strip_prefix('='))
            .unwrap_or_else(|| panic!("missing `{key}` in stats line: {line}"))
            .parse()
            .unwrap_or_else(|_| panic!("non-numeric `{key}` in stats line: {line}"))
    };
    (
        parse_count("tier1_callables"),
        parse_count("lazy_modules"),
        parse_count("lazy_callables"),
    )
}

#[test]
fn re_pattern_finditer_and_match_regs_differential_parity() {
    let script = r#"
import re


def outcome(label, fn):
    try:
        res = fn()
        print(f"{label}:OK:{res!r}")
    except BaseException as exc:
        print(f"{label}:{type(exc).__name__}:{exc}")


def snap(it):
    out = []
    for m in it:
        out.append((
            m.regs,
            m.lastindex,
            m.lastgroup,
            m.pos,
            m.endpos,
            m.span(),
            m.start(),
            m.end(),
            m.group(),
            m.groups(),
            sorted(m.groupdict().items()),
        ))
    return out


class Idx:
    def __init__(self, v):
        self.v = v

    def __index__(self):
        return self.v

    def __repr__(self):
        return f"Idx({self.v})"


class StrSub(str):
    pass


class BytesSub(bytes):
    pass


# 1. Direct, bound, and unbound finditer across warmed loops (hits DirectNativeMethod fast lane).
p_tok = re.compile(r"\s*(?:(?P<num>\d+)|(?P<word>\w+)|(?P<sym>.))")
src_tok = "x = 12 + foo(bar, 3) * 45"
fi_bound = p_tok.finditer
r_direct = r_bound = r_unbound = None
for _ in range(20):
    r_direct = snap(p_tok.finditer(src_tok))
    r_bound = snap(fi_bound(src_tok))
    r_unbound = snap(re.Pattern.finditer(p_tok, src_tok))
assert r_direct == r_bound == r_unbound
print("tok_count:", len(r_direct), "sample:", r_direct[:4])

# 2. Subjects: str (ASCII & wide UTF-8), bytes, bytearray, memoryview (incl. sliced), subclasses.
p_str = re.compile(r"(?P<w>\w+)")
for label, subj in [
    ("ascii", "one two three"),
    ("wide", "\u00e9\u00e0 \u4e2d\u6587 \U0001f600 abc"),
    ("str_sub", StrSub("alpha beta")),
]:
    print(f"str_{label}:", snap(p_str.finditer(subj)))
    print(f"str_{label}_slice:", snap(p_str.finditer(subj, 1, 7)))

p_bytes = re.compile(rb"(?P<w>[a-z]+)")
for label, subj in [
    ("bytes", b"ab 12 cd"),
    ("bytearray", bytearray(b"ab 12 cd")),
    ("mv", memoryview(b"ab 12 cd")),
    ("mv_slice", memoryview(b"xxab 12 cdyy")[2:10]),
    ("bytes_sub", BytesSub(b"ab 12 cd")),
]:
    print(f"bytes_{label}:", snap(p_bytes.finditer(subj)))
    print(f"bytes_{label}_slice:", snap(p_bytes.finditer(subj, 1, 7)))

# 3. pos / endpos positional (incl. negative, clamped, bool, __index__, overflow) and keywords.
p_ab = re.compile(r"a+")
for pos, endpos in [
    (-5, 100),
    (0, 0),
    (1, 1),
    (3, 1),
    (1, 4),
    (False, True),
    (True, 5),
    (Idx(1), Idx(4)),
]:
    outcome(f"pos_{type(pos).__name__}_{pos}_{endpos}", lambda pos=pos, endpos=endpos: snap(p_ab.finditer("baaabaa", pos, endpos)))
    if isinstance(pos, int) and not isinstance(pos, bool):
        outcome(f"pos_kw_{pos}_{endpos}", lambda pos=pos, endpos=endpos: snap(p_ab.finditer(string="baaabaa", pos=pos, endpos=endpos)))

outcome("pos_only_2arg", lambda: snap(p_ab.finditer("baaabaa", 2)))
outcome("pos_kw_only", lambda: snap(p_ab.finditer("baaabaa", pos=2)))
outcome("endpos_kw_only", lambda: snap(p_ab.finditer("baaabaa", endpos=4)))
outcome("pos_overflow", lambda: p_ab.finditer("aaa", 2**100))
outcome("endpos_overflow", lambda: p_ab.finditer("aaa", 0, 2**100))

# 4. Zero-width / empty matches.
print("empty_a_star:", snap(re.compile(r"a*").finditer("aba", 0, 3)))
print("empty_a_star_slice:", snap(re.compile(r"a*").finditer("aba", 1, 2)))
print("empty_ml:", snap(re.compile(r"^|$", re.M).finditer("a\nb")))

# 5. Capture groups across SmallVec inline boundary (0, 1, 3, 4, 7, 8, 12, 35 > POOL_MATCH_MAX_REGS_CAP).
for ng in (0, 1, 3, 4, 7, 8, 12, 35):
    if ng == 0:
        pat = re.compile(r"a")
        subj = "a"
    else:
        pat = re.compile("".join(f"(?P<g{i}>a)" if i % 2 == 0 else "(b?)" for i in range(ng)))
        subj = "a" * ((ng + 1) // 2)
    rows = snap(pat.finditer(subj))
    print(f"groups_{ng}:", rows)
    # Force recycle across > 32 cap and verify subsequent small match is clean.
    small_rows = snap(re.compile(r"(?P<x>\d+)").finditer("42 7"))
    assert len(small_rows) == 2 and small_rows[0][0] == ((0, 2), (0, 2))

# 6. Error precedence vs CPython 3.12.3.
for label, fn in [
    ("no_args", lambda: p_ab.finditer()),
    ("too_many_args", lambda: p_ab.finditer("a", 0, 1, 2)),
    ("bad_kw", lambda: p_ab.finditer("a", bad=1)),
    ("missing_string_kw", lambda: p_ab.finditer(pos=1)),
    ("str_pat_bytes", lambda: p_ab.finditer(b"a")),
    ("str_pat_bytearray", lambda: p_ab.finditer(bytearray(b"a"))),
    ("str_pat_mv", lambda: p_ab.finditer(memoryview(b"a"))),
    ("bytes_pat_str", lambda: p_bytes.finditer("a")),
    ("non_str", lambda: p_ab.finditer(123)),
    ("non_str_bad_pos", lambda: p_ab.finditer(123, "bad_pos")),
    ("bad_receiver", lambda: re.Pattern.finditer(object(), "a")),
]:
    outcome(f"err_{label}", fn)
"#;
    assert_differential_parity(script);
}

#[test]
fn startup_diet_unchanged() {
    let s_stats = run_registry_stats(&["-S", "-c", "pass"]);
    assert_eq!(s_stats.0, 252, "unexpected tier1_callables under -S");
    assert_eq!(
        (s_stats.1, s_stats.2),
        (0, 0),
        "expected zero lazy modules/callables under -S"
    );

    let re_base = run_registry_stats(&["-c", "import re; p = re.compile(r'(\\w+)')"]);
    let re_finditer = run_registry_stats(&[
        "-c",
        "import re; p = re.compile(r'(\\w+)'); list(p.finditer('a b'))",
    ]);
    assert_eq!(
        re_finditer, re_base,
        "Pattern.finditer fast lane must not register extra modules or callables"
    );

    if cfg!(windows) {
        assert_eq!(run_registry_stats(&["-c", "pass"]), (252, 2, 163));
        assert_eq!(
            run_registry_stats(&["-c", "import pydoc, json; pydoc.render_doc(json)"]),
            (252, 31, 2244),
        );
    }
}
