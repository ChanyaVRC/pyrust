//! CPython 3.12.3 differential parity and Startup Diet tests for PyRust v22
//! Wave 3 Unit U4 (`#4379`):
//! - Direct 1-hop `CallReg` dispatch for `PyClass` and `BoundMethod`
//! - Zero-copy register slice for module `NativeInitFast`
//! - Streamlined bound `set.add` `CallReg` and immediate 2-tuple unpack

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

const STATS_ENV_VAR: &str = "PYRUST_REGISTRY_STATS";
const STATS_PREFIX: &str = "pyrust-registry: ";

fn apply_no_window(cmd: &mut Command) {
    cmd.env("PYTHONIOENCODING", "utf-8").env("PYTHONUTF8", "1");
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
fn call_reg_bound_method_and_pyclass_direct_dispatch_parity() {
    let script = r##"
import sys
from dataclasses import dataclass
from io import BytesIO

class Box:
    def __init__(self, base=0):
        self.base = base

    def m0(self):
        return self.base

    def m1(self, x):
        return self.base + x

    def m2(self, x, y=10):
        return (self.base, x, y)

    def mvar(self, *args, **kw):
        return (self.base, args, sorted(kw.items()))

    def mself(self, n):
        if n <= 0:
            return self.base
        return self.mself(n - 1) + 1

class AltBox:
    def m1(self, x):
        return f"alt:{x}"

def test_bound_methods():
    b = Box(5)
    g0 = b.m0
    g1 = b.m1
    g2 = b.m2
    gv = b.mvar
    gs = b.mself
    res = []
    for i in range(6):
        res.append((g0(), g1(i), g2(i), g2(i, i), gv(i, i + 1)))
    # Non-contiguous duplicated argument and dst == func alias.
    x = 7
    res.append(g2(x, x))
    g1_alias = b.m1
    g1_alias = g1_alias(3)
    res.append(g1_alias)
    # Self-recursive bound method.
    res.append(gs(4))
    # Polymorphic bound method call site.
    def call_bm(fn, v):
        return fn(v)
    a = AltBox()
    poly = [call_bm(b.m1, 2), call_bm(b.m1, 3), call_bm(a.m1, 4), call_bm(b.m1, 5)]
    # Variadic with omitted defaults / kwargs fallback.
    res.append((gv(), gv(1), gv(1, 2), gv(1, k=2)))
    print("bound:", res, poly)

test_bound_methods()

class Empty:
    pass

class P1:
    def __init__(self, x):
        self.x = x

class P2:
    def __init__(self, x, y=9):
        self.x = x
        self.y = y

@dataclass
class DC:
    x: int
    y: int

class CallableInst:
    def __init__(self, bias):
        self.bias = bias
    def __call__(self, x, y=1):
        return self.bias + x + y

class Meta(type):
    def __call__(cls, *args, **kw):
        inst = super().__call__(*args, **kw)
        inst.meta_marked = True
        return inst

class MetaCls(metaclass=Meta):
    def __init__(self, v):
        self.v = v

class CustomNewReturnsOther:
    def __new__(cls, v):
        return ("other", v)
    def __init__(self, v):
        raise AssertionError("__init__ must be skipped when __new__ returns non-instance")

class BadInit:
    def __init__(self, v):
        return v

class CustomExc(ValueError):
    pass

def test_pyclass_calls():
    C = Empty
    K1 = P1
    K2 = P2
    D = DC
    VE = ValueError
    SI = StopIteration
    CE = CustomExc
    BIO = BytesIO
    INT = int
    CI = CallableInst(10)
    MC = MetaCls
    CN = CustomNewReturnsOther
    BI = BadInit

    out = []
    for i in range(6):
        e = C()
        o1 = K1(i)
        o2 = K2(i, i + 1)
        o2d = K2(i)
        o2same = K2(i, i)
        dc = D(i, i * 2)
        ve = VE(f"err-{i}")
        si = SI(i)
        ce = CE("msg", i)
        bio = BIO(b"abc")
        n = INT("ff", 16)
        out.append((type(e).__name__, o1.x, o2.x, o2.y, o2d.y, o2same.x, o2same.y, dc.x, dc.y, ve.args, si.value, ce.args, bio.getvalue(), n))
    # Aliasing dst == func and dst == arg0.
    k_alias = P1
    k_alias = k_alias(42)
    out.append(k_alias.x)
    val_alias = 99
    val_alias = K1(val_alias)
    out.append(val_alias.x)
    # Fallbacks: callable instance, custom metaclass, __new__ override, non-None __init__, kwargs.
    out.append((CI(2), CI(2, 5)))
    mc = MC(11)
    out.append((mc.v, mc.meta_marked))
    out.append(CN(7))
    try:
        BI(123)
    except TypeError as exc:
        out.append(("bad_init", type(exc).__name__, str(exc)))
    out.append(K2(y=3, x=2).x)
    # Class mutation invalidates cached PlainClassPlan.
    class Mutable:
        def __init__(self, x):
            self.x = x
    def make_mut(cls, x):
        return cls(x)
    for i in range(5):
        out.append(make_mut(Mutable, i).x)
    def new_init(self, x):
        self.x = x * 10
    Mutable.__init__ = new_init
    out.append(make_mut(Mutable, 4).x)
    # Unicode stdout check for Windows UTF-8 stdio guard.
    print("pyclass:", len(out), out[0], out[-5:], "αβγ-日本語")

test_pyclass_calls()

def test_unbound_order():
    def unset_func_and_arg(flag):
        if flag:
            f = lambda a, b: (a, b)
            x = 1
            y = 2
        return f(x, y)

    def unset_arg0(flag):
        f = lambda a, b: (a, b)
        if flag:
            x = 1
            y = 2
        return f(x, y)

    def unset_arg1(flag):
        f = lambda a, b: (a, b)
        x = 1
        if flag:
            y = 2
        return f(x, y)

    def unset_bm_arg0(flag):
        b = Box(1)
        g = b.m2
        if flag:
            x = 1
            y = 2
        return g(x, y)

    def unset_bm_arg1(flag):
        b = Box(1)
        g = b.m2
        x = 1
        if flag:
            y = 2
        return g(x, y)

    def unset_cls_arg0(flag):
        K = P2
        if flag:
            x = 1
            y = 2
        return K(x, y)

    def unset_cls_arg1(flag):
        K = P2
        x = 1
        if flag:
            y = 2
        return K(x, y)

    def unset_cls_arg0_1(flag):
        K = P1
        if flag:
            x = 1
        return K(x)

    for fn in (unset_func_and_arg, unset_arg0, unset_arg1, unset_bm_arg0, unset_bm_arg1, unset_cls_arg0, unset_cls_arg1, unset_cls_arg0_1):
        try:
            fn(False)
            raise AssertionError(f"expected UnboundLocalError from {fn.__name__}")
        except UnboundLocalError as exc:
            print("unbound:", fn.__name__, type(exc).__name__)

test_unbound_order()

def test_try_and_hooks():
    b = Box(3)
    def run_calls(flag):
        g = b.m1
        K = P1
        VE = ValueError
        BIO = BytesIO
        INT = int
        res = []
        for i in range(4):
            try:
                res.append((g(i), K(i).x, VE("v").args[0], BIO(b"hi").getvalue(), INT("a", 16)))
                if flag and i == 2:
                    raise RuntimeError("boom")
            except RuntimeError as exc:
                res.append(str(exc))
        return res

    # Warm with hooks off.
    warm = run_calls(True)
    # Trace hook active, then cleared.
    trace_events = []
    def tracer(frame, event, arg):
        if event in ("call", "return"):
            trace_events.append((event, frame.f_code.co_name))
        return tracer

    sys.settrace(tracer)
    try:
        traced = run_calls(False)
    finally:
        sys.settrace(None)

    # Profile hook active, then cleared.
    prof_events = []
    def profiler(frame, event, arg):
        if event in ("call", "return"):
            prof_events.append((event, frame.f_code.co_name))
        elif event in ("c_call", "c_return"):
            prof_events.append((event, getattr(arg, "__name__", str(arg))))

    sys.setprofile(profiler)
    try:
        profiled = run_calls(False)
    finally:
        sys.setprofile(None)

    # Verify cleared hooks run cleanly on fast path again.
    after = run_calls(True)
    assert warm == after
    assert traced == profiled
    assert ("call", "m1") in trace_events and ("return", "m1") in trace_events
    assert ("call", "__init__") in trace_events and ("return", "__init__") in trace_events
    assert ("call", "m1") in prof_events and ("return", "m1") in prof_events
    assert ("call", "__init__") in prof_events and ("return", "__init__") in prof_events
    print("hooks_ok:", len(warm), len(traced), ("call", "m1") in prof_events)

test_try_and_hooks()
"##;
    assert_differential_parity(script);
}

#[test]
fn module_native_init_fast_zero_copy_parity() {
    let script = r##"
import collections
import datetime
import io
import sys

def make_bio_zero():
    return io.BytesIO()

def make_bio_arg0(data):
    return io.BytesIO(data)

def make_bio_arg1(pad, data):
    return io.BytesIO(data)

def make_bio_alias(data):
    data = io.BytesIO(data)
    return data

out = []
for i in range(6):
    b0 = make_bio_zero()
    b1 = make_bio_arg0(b"abc")
    b2 = make_bio_arg1(i, bytearray(b"xyz"))
    b3 = make_bio_alias(b"alias")
    s0 = io.StringIO("hi")
    q0 = collections.deque([1, i])
    d0 = datetime.date(2024, 2, 29)
    out.append((b0.getvalue(), b1.getvalue(), b2.getvalue(), b3.getvalue(), s0.getvalue(), list(q0), str(d0)))
print("warm:", len(out), out[0], out[-1])

# Unset argument register raises UnboundLocalError before entering native init.
def unset_arg0(flag):
    if flag:
        d = b"ok"
    return io.BytesIO(d)

def unset_arg1(flag):
    pad = 0
    if flag:
        d = b"ok"
    return io.BytesIO(d)

for fn in (unset_arg0, unset_arg1):
    try:
        fn(False)
        raise AssertionError(f"expected UnboundLocalError from {fn.__name__}")
    except UnboundLocalError as exc:
        print("mod_unset:", fn.__name__, type(exc).__name__)

# Invalid argument errors, closed stream ValueError, and keyword call fallback.
for call in (
    lambda: io.BytesIO(123),
    lambda: io.BytesIO(b"a", b"b"),
):
    try:
        call()
        raise AssertionError("expected TypeError")
    except TypeError as exc:
        print("mod_err:", type(exc).__name__)

closed = io.BytesIO(b"closed")
closed.close()
try:
    closed.getvalue()
    raise AssertionError("expected ValueError on closed BytesIO")
except ValueError as exc:
    print("mod_closed:", type(exc).__name__, str(exc))

kw_bio = io.BytesIO(initial_bytes=b"kw-ok")
print("mod_kw:", kw_bio.getvalue())

# Re-entrant __iter__ mutating module attribute during collections.deque init.
orig_deque = collections.deque
class ReentrantIter:
    def __iter__(self):
        collections.deque = lambda xs: ("swapped", list(xs))
        yield 1
        yield 2
try:
    q = collections.deque(ReentrantIter())
    print("reentrant_deque:", list(q))
finally:
    collections.deque = orig_deque

# Trace / profile hooks remain active on module NativeInitFast sites.
events = []
def tracer(frame, event, arg):
    if event in ("call", "return"):
        events.append((event, frame.f_code.co_name))
    return tracer

def prof(frame, event, arg):
    if event in ("call", "return"):
        events.append((event, frame.f_code.co_name))
    elif event in ("c_call", "c_return"):
        events.append((event, getattr(arg, "__name__", str(arg))))

sys.settrace(tracer)
try:
    tr = make_bio_arg0(b"traced").getvalue()
finally:
    sys.settrace(None)

events_prof = []
def prof2(frame, event, arg):
    if event in ("call", "return"):
        events_prof.append((event, frame.f_code.co_name))
sys.setprofile(prof2)
try:
    pr = make_bio_arg1(0, b"profiled").getvalue()
finally:
    sys.setprofile(None)

print("mod_hooks:", tr, pr, ("call", "make_bio_arg0") in events, ("call", "make_bio_arg1") in events_prof)
"##;
    assert_differential_parity(script);
}

#[test]
fn call_unpack_fast_lanes_preserve_startup_diet() {
    let bare = run_registry_stats(&["-S", "-c", "pass"]);
    assert_eq!(bare, (252, 0, 0));

    let site_pass = run_registry_stats(&["-c", "pass"]);
    assert_eq!(site_pass.0, 252);

    if cfg!(windows) {
        assert_eq!(site_pass, (252, 2, 163));
        assert_eq!(
            run_registry_stats(&["-c", "import pydoc, json; pydoc.render_doc(json)"]),
            (252, 31, 2244)
        );
    }
}
