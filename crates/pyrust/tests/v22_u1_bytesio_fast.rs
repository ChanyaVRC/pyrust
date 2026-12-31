//! CPython 3.12.3 differential parity and Startup Diet tests for PyRust v22
//! Wave 1 Unit U1 (`#4376`):
//! - `io.BytesIO.read` and `io.BytesIO.readlines` `DirectNativeMethod` fast lanes
//! - Single-pass `bytes_buffer::read_lines` when `hint <= 0`
//! - Zero-fill-free EOF append path in `bytes_buffer::write`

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

fn run_registry_stats(args: &[&str]) -> (usize, usize, usize) {
    let mut cmd = Command::new(pyrust_bin());
    apply_no_window(&mut cmd);
    cmd.env(STATS_ENV_VAR, "1")
        .env("PYTHONHASHSEED", "0")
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
fn bytesio_read_readlines_differential_parity() {
    let script = r#"
import io
import sys


def outcome(label, fn):
    try:
        res = fn()
        print(f"{label}:OK:{res!r}")
    except BaseException as exc:
        print(f"{label}:{type(exc).__name__}:{exc}")


class Idx:
    def __index__(self):
        return 2


def run_hint_and_read_matrix():
    sample = b"ab\ncd\nef"
    for hint in (None, -99, -1, 0, False, True, 1, 2, 3, 4, 5, 10, 100):
        b1 = io.BytesIO(sample)
        print("rl_direct", hint, repr(b1.readlines(hint)), b1.tell())
        b2 = io.BytesIO(sample)
        rl = b2.readlines
        print("rl_bound", hint, repr(rl(hint)), b2.tell())
        b3 = io.BytesIO(sample)
        print("rl_unbound", hint, repr(io.BytesIO.readlines(b3, hint)), b3.tell())

    # Warmed no-arg loops for DirectNativeMethod + bound fast lanes.
    for _ in range(20):
        b = io.BytesIO(sample)
        rl = b.readlines
        assert rl() == [b"ab\n", b"cd\n", b"ef"]
        assert b.tell() == len(sample)
        b.seek(0)
        assert b.readlines() == [b"ab\n", b"cd\n", b"ef"]
        assert b.tell() == len(sample)
        b.seek(0)
        rd = b.read
        assert rd() == sample
        assert b.tell() == len(sample)
        b.seek(0)
        assert b.read() == sample
        assert b.tell() == len(sample)
    print("warm_noarg:OK")

    # Inclusive byte cutoff check on exact line boundaries.
    for hint in (1, 2, 3, 4, 5, 6, 7, 8, 9):
        b = io.BytesIO(sample)
        got = b.readlines(hint)
        print("inclusive_cutoff", hint, repr(got), b.tell())

    # Diverse buffer shapes for single-pass read_lines (hint <= 0).
    short_first_long_rest = b"a\n" + b"".join(f"{i:04d}_" .encode() * 12 + b"\n" for i in range(1200))
    long_first_short_rest = (b"X" * 2048 + b"\n") + b"y\n" * 1200
    no_nl_large = b"z" * 4096
    shapes = [
        ("empty", b""),
        ("one_byte", b"x"),
        ("one_nl", b"\n"),
        ("leading_nls", b"\n\n\nabc\n"),
        ("trailing_no_nl", b"ab\ncd\nef"),
        ("no_nl_small", b"no_newline_at_all"),
        ("smallbytes_31", b"1234567890\n1234567890\n123456789"),
        ("heapbytes_32", b"1234567890\n1234567890\n1234567890"),
        ("no_nl_large", no_nl_large),
        ("short_first_long_rest", short_first_long_rest),
        ("long_first_short_rest", long_first_short_rest),
    ]
    for name, payload in shapes:
        # Borrowed backing
        b = io.BytesIO(payload)
        got = b.readlines()
        print("shape_borrowed", name, len(got), got == payload.splitlines(True), b.tell())
        # Mid-line, exact EOF, past EOF
        b.seek(1)
        got_mid = b.readlines()
        print("shape_mid", name, len(got_mid), b"".join(got_mid) == payload[1:], b.tell())
        b.seek(len(payload))
        print("shape_eof", name, repr(b.readlines()), repr(b.read()), b.tell())
        b.seek(len(payload) + 50)
        print("shape_past_eof", name, repr(b.readlines()), repr(b.read()), b.tell())
        # Inline backing (after write)
        bi = io.BytesIO()
        bi.write(payload)
        bi.seek(0)
        goti = bi.readlines()
        print("shape_inline", name, len(goti), goti == payload.splitlines(True), bi.tell())
        # Shared backing (active memoryview export and after release)
        bs = io.BytesIO(payload)
        mv = bs.getbuffer()
        gots = bs.readlines()
        print("shape_shared", name, len(gots), gots == payload.splitlines(True), bs.tell())
        bs.seek(0)
        print("shape_shared_read", name, bs.read() == payload, bs.tell())
        mv.release()
        bs.seek(0)
        print("shape_released", name, bs.readlines() == payload.splitlines(True), bs.tell())

    # read() parameter matrix + boxed i64 outside inline i48 range.
    for arg in (None, -50, -1, 0, False, True, 1, 3, 8, 100, 1 << 50):
        b = io.BytesIO(sample)
        rd = b.read
        print("rd_direct", arg, repr(b.read(arg)), b.tell())
        b2 = io.BytesIO(sample)
        rd2 = b2.read
        print("rd_bound", arg, repr(rd2(arg)), b2.tell())
        b3 = io.BytesIO(sample)
        print("rd_unbound", arg, repr(io.BytesIO.read(b3, arg)), b3.tell())

    for h in (1 << 50, -(1 << 50)):
        b = io.BytesIO(sample)
        print("rl_boxed_i64", h, repr(b.readlines(h)), b.tell())

    # Error precedence matching CPython 3.12.3 (open and closed).
    bo = io.BytesIO(sample)
    rl_o = bo.readlines
    rd_o = bo.read
    for label, fn in [
        ("open.rl.Idx", lambda: bo.readlines(Idx())),
        ("open.rl_b.Idx", lambda: rl_o(Idx())),
        ("open.rl.str", lambda: bo.readlines("2")),
        ("open.rl_b.str", lambda: rl_o("2")),
        ("open.rl.float", lambda: bo.readlines(1.5)),
        ("open.rl.big", lambda: bo.readlines(1 << 100)),
        ("open.rl.neg_big", lambda: bo.readlines(-(1 << 100))),
        ("open.rl.2args", lambda: bo.readlines(1, 2)),
        ("open.rl_b.2args", lambda: rl_o(1, 2)),
        ("open.rl.kw", lambda: bo.readlines(hint=1)),
        ("open.rl_b.kw", lambda: rl_o(hint=1)),
        ("open.rd.str", lambda: bo.read("2")),
        ("open.rd_b.str", lambda: rd_o("2")),
        ("open.rd.float", lambda: bo.read(1.5)),
        ("open.rd.2args", lambda: bo.read(1, 2)),
        ("open.rd_b.2args", lambda: rd_o(1, 2)),
        ("open.rd.kw", lambda: bo.read(size=1)),
        ("open.rd_b.kw", lambda: rd_o(size=1)),
        ("open.r1.2args", lambda: bo.read1(1, 2)),
        ("open.r1.kw", lambda: bo.read1(size=1)),
    ]:
        outcome(label, fn)

    bc = io.BytesIO(sample)
    bc.close()
    rl_c = bc.readlines
    rd_c = bc.read
    for label, fn in [
        ("closed.rl()", lambda: bc.readlines()),
        ("closed.rl_b()", lambda: rl_c()),
        ("closed.rl(None)", lambda: bc.readlines(None)),
        ("closed.rl(2)", lambda: bc.readlines(2)),
        ("closed.rl(str)", lambda: bc.readlines("x")),
        ("closed.rl(Idx)", lambda: bc.readlines(Idx())),
        ("closed.rl(big)", lambda: bc.readlines(1 << 100)),
        ("closed.rl(2args)", lambda: bc.readlines(1, 2)),
        ("closed.rl_b(2args)", lambda: rl_c(1, 2)),
        ("closed.rl(kw)", lambda: bc.readlines(hint=1)),
        ("closed.rl_b(kw)", lambda: rl_c(hint=1)),
        ("closed.rd()", lambda: bc.read()),
        ("closed.rd_b()", lambda: rd_c()),
        ("closed.rd(None)", lambda: bc.read(None)),
        ("closed.rd(-1)", lambda: bc.read(-1)),
        ("closed.rd(0)", lambda: bc.read(0)),
        ("closed.rd(5)", lambda: bc.read(5)),
        ("closed.rd(True)", lambda: bc.read(True)),
        ("closed.rd(str)", lambda: bc.read("x")),
        ("closed.rd_b(str)", lambda: rd_c("x")),
        ("closed.rd(2args)", lambda: bc.read(1, 2)),
        ("closed.rd_b(2args)", lambda: rd_c(1, 2)),
        ("closed.rd(kw)", lambda: bc.read(size=1)),
        ("closed.rd_b(kw)", lambda: rd_c(size=1)),
        ("closed.r1(2args)", lambda: bc.read1(1, 2)),
        ("closed.r1(kw)", lambda: bc.read1(size=1)),
        ("closed.r1(str)", lambda: bc.read1("x")),
    ]:
        outcome(label, fn)

    # Subclass inherit / override / mid-loop monkey-patch.
    class SubInherit(io.BytesIO):
        pass

    si = SubInherit(sample)
    si_rd = si.read
    si_rl = si.readlines
    for _ in range(18):
        si.seek(0)
        assert si.read(4) == b"ab\nc"
        assert si.readlines() == [b"d\n", b"ef"]
        si.seek(0)
        assert si_rd(3) == b"ab\n"
        assert si_rl() == [b"cd\n", b"ef"]
    print("sub_inherit:OK")

    class SubOverride(io.BytesIO):
        def read(self, size=-1):
            return b"R:" + super().read(size)

        def readlines(self, hint=-1):
            return [b"L:" + x for x in super().readlines(hint)]

    so = SubOverride(sample)
    print("sub_override_rd", repr(so.read(2)))
    print("sub_override_rl", repr(so.readlines()))

    class SubPatch(io.BytesIO):
        pass

    sp = SubPatch(sample)
    patch_out = []
    for i in range(6):
        sp.seek(0)
        patch_out.append((sp.read(2), sp.readlines()))
        if i == 3:
            SubPatch.read = lambda self, n=-1: b"MP_R"
            SubPatch.readlines = lambda self, h=-1: [b"MP_RL"]
    del SubPatch.read
    del SubPatch.readlines
    print("sub_patch", repr(patch_out))

    # Instance attribute shadowing (pre-loop and mid-loop) on exact BytesIO and subclass.
    be = io.BytesIO(sample)
    be.read = lambda *a: b"EX_R"
    be.readlines = lambda *a: [b"EX_RL"]
    print("exact_inst_pre", repr([(be.read(2), be.readlines()) for _ in range(4)]))

    bem = io.BytesIO(sample)
    exact_mid = []
    for i in range(6):
        bem.seek(0)
        exact_mid.append((bem.read(2), bem.readlines()))
        if i == 3:
            bem.read = lambda *a: b"EX_MID_R"
            bem.readlines = lambda *a: [b"EX_MID_RL"]
    print("exact_inst_mid", repr(exact_mid))

    sm = SubInherit(sample)
    sub_mid = []
    for i in range(6):
        sm.seek(0)
        sub_mid.append((sm.read(2), sm.readlines()))
        if i == 3:
            sm.read = lambda *a: b"SUB_MID_R"
            sm.readlines = lambda *a: [b"SUB_MID_RL"]
    print("sub_inst_mid", repr(sub_mid))

    # setprofile and settrace armed after warming fast lanes.
    bp = io.BytesIO(sample)
    rd_p = bp.read
    rl_p = bp.readlines

    def run_all():
        bp.seek(0)
        a = bp.read(3)
        b = bp.readlines()
        bp.seek(0)
        c = rd_p(3)
        d = rl_p()
        return (a, b, c, d)

    for _ in range(16):
        assert run_all() == (b"ab\n", [b"cd\n", b"ef"], b"ab\n", [b"cd\n", b"ef"])

    prof_events = []

    def profiler(frame, event, arg):
        if event in ("call", "return"):
            prof_events.append((event, frame.f_code.co_name))

    sys.setprofile(profiler)
    try:
        r_prof = run_all()
    finally:
        sys.setprofile(None)
    print("profile_ok", r_prof == (b"ab\n", [b"cd\n", b"ef"], b"ab\n", [b"cd\n", b"ef"]), ("call", "run_all") in prof_events, ("return", "run_all") in prof_events)

    trace_events = []

    def tracer(frame, event, arg):
        if event in ("call", "return"):
            trace_events.append((event, frame.f_code.co_name))
        return tracer

    sys.settrace(tracer)
    try:
        r_trace = run_all()
    finally:
        sys.settrace(None)
    print("trace_ok", r_trace == (b"ab\n", [b"cd\n", b"ef"], b"ab\n", [b"cd\n", b"ef"]), ("call", "run_all") in trace_events, ("return", "run_all") in trace_events)


run_hint_and_read_matrix()
"#;
    assert_differential_parity(script);
}

#[test]
fn bytesio_write_eof_gap_overwrite_cow_export_parity() {
    let script = r##"
import io


def outcome(label, fn):
    try:
        res = fn()
        print(f"{label}:OK:{res!r}")
    except BaseException as exc:
        print(f"{label}:{type(exc).__name__}:{exc}")


# 1. Repeated EOF appends on Inline backing (direct + bound, >1000 ops).
chunk = b"line 0123456789 some text here\n"
b_dir = io.BytesIO()
for _ in range(1200):
    assert b_dir.write(chunk) == len(chunk)
assert b_dir.tell() == 1200 * len(chunk)
assert b_dir.getvalue() == chunk * 1200

b_bnd = io.BytesIO()
w = b_bnd.write
for _ in range(1200):
    assert w(chunk) == len(chunk)
assert b_bnd.tell() == 1200 * len(chunk)
assert b_bnd.getvalue() == chunk * 1200
print("eof_append_1200:OK")

# Empty writes at 0, at EOF, and far past EOF on Inline backing.
bi = io.BytesIO()
print("inline_empty_0", bi.write(b""), bi.tell(), repr(bi.getvalue()))
print("inline_first", bi.write(b"abcd"), bi.tell(), repr(bi.getvalue()))
print("inline_empty_eof", bi.write(b""), bi.tell(), repr(bi.getvalue()))
bi.seek(100)
print("inline_empty_past_eof", bi.write(b""), bi.tell(), repr(bi.getvalue()))

# 2. NUL-byte gap fill on BOTH Inline and Borrowed backings.
bi_gap = io.BytesIO()
bi_gap.write(b"abc")
bi_gap.seek(8)
print("inline_gap", bi_gap.write(b"XY"), bi_gap.tell(), repr(bi_gap.getvalue()))

orig_gap = b"abc"
bb_gap = io.BytesIO(orig_gap)
bb_gap.seek(8)
print("borrowed_gap", bb_gap.write(b"XY"), bb_gap.tell(), repr(bb_gap.getvalue()), repr(orig_gap))

# 3. In-place overwrite and straddling-EOF overwrite on BOTH Inline and Borrowed.
bi_ov = io.BytesIO()
bi_ov.write(b"0123456789")
bi_ov.seek(2)
print("inline_ov_in", bi_ov.write(b"AB"), bi_ov.tell(), repr(bi_ov.getvalue()))
bi_ov.seek(8)
print("inline_ov_straddle", bi_ov.write(b"WXYZ"), bi_ov.tell(), repr(bi_ov.getvalue()))
print("inline_after_straddle_eof", bi_ov.write(b"!"), bi_ov.tell(), repr(bi_ov.getvalue()))

orig_ov = b"0123456789"
bb_ov = io.BytesIO(orig_ov)
bb_ov.seek(2)
print("borrowed_ov_in", bb_ov.write(b"AB"), bb_ov.tell(), repr(bb_ov.getvalue()), repr(orig_ov))
bb_ov2 = io.BytesIO(orig_ov)
bb_ov2.seek(8)
print("borrowed_ov_straddle", bb_ov2.write(b"WXYZ"), bb_ov2.tell(), repr(bb_ov2.getvalue()), repr(orig_ov))

# COW promotion at EOF on Borrowed backing.
orig_init = b"initial"
bb_eof = io.BytesIO(orig_init)
bb_eof.seek(0, 2)
print("borrowed_eof", bb_eof.write(b"_tail"), bb_eof.tell(), repr(bb_eof.getvalue()), repr(orig_init))
bb_zero = io.BytesIO(orig_init)
print("borrowed_zero", bb_zero.write(b"IN"), bb_zero.tell(), repr(bb_zero.getvalue()), repr(orig_init))

# 4. Active memoryview export raises BufferError; works on Shared after release.
bs = io.BytesIO(b"hello")
mv = bs.getbuffer()
outcome("export.write.x", lambda: bs.write(b"x"))
outcome("export.write.empty", lambda: bs.write(b""))
mv.release()
bs.seek(0, 2)
print("shared_eof", bs.write(b"!"), bs.tell(), repr(bs.getvalue()))
bs.seek(1)
print("shared_ov", bs.write(b"E"), bs.tell(), repr(bs.getvalue()))
bs.seek(9)
print("shared_gap", bs.write(b"Z"), bs.tell(), repr(bs.getvalue()))

# 5. Closed stream raises ValueError on both non-empty and empty writes.
bc = io.BytesIO(b"abc")
bc.close()
w_c = bc.write
outcome("closed.write.x", lambda: bc.write(b"x"))
outcome("closed.write_b.x", lambda: w_c(b"x"))
outcome("closed.write.empty", lambda: bc.write(b""))
outcome("closed.write_b.empty", lambda: w_c(b""))

# 6. bytearray, memoryview, sliced memoryview, writelines, and invalid types.
bm = io.BytesIO()
src_ba = bytearray(b"012345")
print("write_ba", bm.write(src_ba), bm.tell())
print("write_mv", bm.write(memoryview(b"AB")), bm.tell())
print("write_mv_slice", bm.write(memoryview(src_ba)[1:4]), bm.tell())
bm.writelines([b"!", bytearray(b"?"), memoryview(b"#")])
print("write_mixed_val", repr(bm.getvalue()), bm.tell())
for label, bad in [("str", "abc"), ("int", 123), ("none", None)]:
    try:
        bm.write(bad)
        print(f"bad.{label}:UNEXPECTED_OK")
    except TypeError:
        print(f"bad.{label}:TypeError")
"##;
    assert_differential_parity(script);
}

#[test]
fn bytesio_fast_lanes_preserve_startup_diet() {
    let bare = run_registry_stats(&["-S", "-c", "pass"]);
    assert_eq!(bare, (252, 0, 0));
    assert_eq!(run_registry_stats(&["-S", "-c", "import io"]), bare);

    let site_pass = run_registry_stats(&["-c", "pass"]);
    assert_eq!(site_pass.0, 252);
    assert_eq!(run_registry_stats(&["-c", "import io"]), site_pass);

    let (tier1, io_mods, io_callables) =
        run_registry_stats(&["-S", "-c", "import io; io.BytesIO(b'a\\nb').readlines()"]);
    assert_eq!((tier1, io_mods), (252, 1));
    assert!(io_callables > 0);

    if cfg!(windows) {
        assert_eq!(site_pass, (252, 2, 163));
        assert_eq!(
            run_registry_stats(&["-c", "import pydoc, json; pydoc.render_doc(json)"]),
            (252, 31, 2244)
        );
    }
}
