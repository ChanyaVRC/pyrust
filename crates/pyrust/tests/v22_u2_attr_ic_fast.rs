//! CPython 3.12.3 differential parity and Startup Diet tests for PyRust v22
//! Wave 2 Unit U2 (`#4377`):
//! - Keyed ptr-eq `InstanceAttr` inline cache & hint refresh
//! - Outlined cold `GetAttr` cache arms (`PolyAttr`, `NativePropertyGet`,
//!   `TupleItem`, `NativeClassMethod`, `ModuleAttr`)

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
fn instance_attr_keyed_reads_hints_wide_and_long_names_parity() {
    let script = r##"
class Box:
    @property
    def p(self):
        return self._x

def read_x(o):
    return o.x

def read_y(o):
    return o.y

def read_p(o):
    return o.p

def read_wide(o):
    return o.a19

def read_long(o):
    return o.attr_xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx

# 1. Monomorphic reads and reversed insertion order (hint miss + refresh).
a = Box()
a.x = 1
a.y = 2
a.z = 3
a._x = 11

b = Box()
b.z = 30
b.y = 20
b.x = 10
b._y = 99
b._x = 22

vals = []
for _ in range(4):
    vals.append((read_x(a), read_y(a), read_p(a)))
for _ in range(4):
    vals.append((read_x(b), read_y(b), read_p(b)))
for _ in range(4):
    vals.append((read_x(a), read_y(a), read_p(a)))
print("order:", vals)

# Mutate inline property backing on reordered instance.
b._x = 222
print("prop_mut:", read_p(a), read_p(b))

# 2. Wide instance (> 16 attrs) exercises aux.index lookup and hint refresh.
w1 = Box()
w2 = Box()
for i in range(24):
    setattr(w1, f"a{i}", i)
for i in range(23, -1, -1):
    setattr(w2, f"a{i}", i + 100)
wide_res = []
for _ in range(3):
    wide_res.append((read_wide(w1), read_wide(w2), read_wide(w1)))
print("wide:", wide_res)

# 3. Long (> 40 bytes, non-interned) attribute names via setattr/getattr/literal.
long_name = "attr_" + "x" * 50
l1 = Box()
l2 = Box()
setattr(l1, long_name, "first")
l2.pad = 0
setattr(l2, long_name, "second")
long_res = []
for _ in range(4):
    long_res.append((read_long(l1), read_long(l2), getattr(l1, long_name)))
print("long:", long_res)
"##;
    assert_differential_parity(script);
}

#[test]
fn instance_attr_invalidation_and_uncacheable_names_parity() {
    let script = r##"
class Base:
    fallback = "base_cls"

class Sub(Base):
    def __getattr__(self, name):
        return f"missing:{name}"

class Other:
    pass

class DataDesc:
    def __init__(self, tag):
        self.tag = tag
    def __get__(self, obj, owner=None):
        if obj is None:
            return self
        return f"data:{self.tag}:{obj.__dict__.get('x')}"
    def __set__(self, obj, val):
        obj.__dict__["x"] = val

class NonDataDesc:
    def __get__(self, obj, owner=None):
        if obj is None:
            return self
        return "nondata"

def read_x(o):
    return o.x

def read_specials(o):
    return (o.__class__.__name__, o.__dict__["x"], type(o).__new__ is object.__new__)

def outcome(fn):
    try:
        return ("OK", fn())
    except BaseException as exc:
        return ("ERR", type(exc).__name__)

# 1. Warm InstanceAttr, then replace __dict__ (is_dict_backed fallback).
o = Sub()
o.x = 10
print("warm:", [read_x(o) for _ in range(4)])
print("specials_before:", read_specials(o))

replacement = {"x": 999}
o.__dict__ = replacement
print("replaced:", read_x(o), o.__dict__ is replacement)
replacement["x"] = 1001
print("mutated_dict:", read_x(o))

# Restore plain inline dict and delete attribute -> falls back to __getattr__.
o2 = Sub()
o2.x = 77
print("o2_warm:", [read_x(o2) for _ in range(3)])
del o2.x
print("o2_del:", read_x(o2))

# 2. Non-data descriptor on class must NOT shadow instance __dict__, but serves missing.
o3 = Sub()
o3.x = "inst_val"
o4 = Sub()
print("nd_warm:", [read_x(o3) for _ in range(3)])
Base.x = NonDataDesc()
print("nd_after:", read_x(o3), read_x(o4))
del Base.x

# 3. Data descriptor added on ancestor invalidates via CLASS_EPOCH.
o5 = Sub()
o5.x = "raw"
print("dd_warm:", [read_x(o5) for _ in range(3)])
Base.x = DataDesc("base")
print("dd_base:", read_x(o5))
Sub.x = DataDesc("sub")
print("dd_sub:", read_x(o5))
del Sub.x
print("dd_sub_del:", read_x(o5))
del Base.x
print("dd_restored:", read_x(o5))

# 4. __class__ reassignment invalidates class_ptr.
o6 = Sub()
o6.x = 55
print("cls_warm:", [read_x(o6) for _ in range(3)])
o6.__class__ = Other
print("cls_other:", read_x(o6))
del o6.x
print("cls_other_del:", outcome(lambda: read_x(o6)))

# 5. Repeated uncacheable special name reads (__class__, __dict__, __new__).
u = Sub()
u.x = 123
print("specials_loop:", [read_specials(u) for _ in range(5)])
print("new_call:", isinstance(Sub.__new__(Sub), Sub))
"##;
    assert_differential_parity(script);
}

#[test]
fn outlined_cold_getattr_cache_arms_parity() {
    let script = r##"
import collections
import datetime
import io
import math
import types

# 1. PolyAttr (Dict + __slots__ + exception Native slots), 3rd class deopt + cooldown.
class DictA:
    def __init__(self, x):
        self.x = x

class SlotB:
    __slots__ = ("x",)
    def __init__(self, x):
        self.x = x

class DictC:
    def __init__(self, x):
        self.x = x

def read_poly(o):
    return o.x

da = DictA(1)
sb = SlotB(2)
dc = DictC(3)
print("poly2:", [(read_poly(da), read_poly(sb)) for _ in range(4)])
print("poly3:", [(read_poly(da), read_poly(sb), read_poly(dc)) for _ in range(4)])
# Trigger post-megamorphic cooldown window with <= 2 classes.
respec = [read_poly(da) if i % 2 == 0 else read_poly(sb) for i in range(150)]
print("poly_respec_sum:", sum(respec))

def read_exc_args(e):
    return e.args

def read_exc_errno(e):
    return e.errno

ve = ValueError("bad")
oe = OSError(13, "denied")
print("exc_poly:", [(read_exc_args(ve), read_exc_args(oe), read_exc_errno(oe)) for _ in range(4)])

# 2. NativePropertyGet (date.year, StringIO.closed, error propagation).
def read_year(d):
    return d.year

def read_closed(s):
    return s.closed

dt = datetime.date(2025, 3, 4)
sio = io.StringIO("hi")
print("native_prop_year:", [read_year(dt) for _ in range(5)])
print("native_prop_closed_open:", [read_closed(sio) for _ in range(5)])
sio.close()
print("native_prop_closed_done:", [read_closed(sio) for _ in range(5)])

class SubDate(datetime.date):
    pass

sd = SubDate(2026, 7, 8)
print("native_prop_sub_before:", [read_year(sd) for _ in range(3)])
SubDate.year = property(lambda self: 9999)
print("native_prop_sub_override:", [read_year(sd) for _ in range(3)])
del SubDate.year
print("native_prop_sub_restored:", [read_year(sd) for _ in range(3)])

# 3. TupleItem (collections.namedtuple field descriptors + subclass override).
Pt = collections.namedtuple("Pt", ["x", "y"])

def read_pt_x(p):
    return p.x

def read_pt_y(p):
    return p.y

pt = Pt(11, 22)
print("tuple_item:", [(read_pt_x(pt), read_pt_y(pt)) for _ in range(5)])

class SubPt(Pt):
    pass

spt = SubPt(33, 44)
print("tuple_item_sub_before:", [read_pt_x(spt) for _ in range(3)])
SubPt.x = property(lambda self: self[0] + 100)
print("tuple_item_sub_after:", [read_pt_x(spt) for _ in range(3)])
del SubPt.x
print("tuple_item_sub_del:", [read_pt_x(spt) for _ in range(3)])

# 4. NativeClassMethod (dict.fromkeys, int.from_bytes).
def get_fromkeys(cls):
    return cls.fromkeys

def get_from_bytes(cls):
    return cls.from_bytes

fk_res = []
fb_res = []
for _ in range(5):
    fk = get_fromkeys(dict)
    fb = get_from_bytes(int)
    fk_res.append(sorted(fk(["a", "b"], 1).items()))
    fb_res.append(fb(b"\x01\x00", "big"))
print("native_cm_fk:", fk_res[0], len(fk_res))
print("native_cm_fb:", fb_res)

# 5. ModuleAttr (math.pi / math.sqrt + custom module mutate/delete/refill).
def read_pi(m):
    return m.pi

def read_sqrt(m):
    return m.sqrt

print("math_pi:", [read_pi(math) for _ in range(5)])
print("math_sqrt:", [read_sqrt(math)(9) for _ in range(5)])

mod = types.ModuleType("u2_dyn_mod")
mod.val = 10
def read_mod_val(m):
    return m.val

print("mod_warm:", [read_mod_val(mod) for _ in range(4)])
mod.val = 20
print("mod_mut:", [read_mod_val(mod) for _ in range(4)])
del mod.val
try:
    read_mod_val(mod)
    print("mod_del:UNEXPECTED_OK")
except AttributeError:
    print("mod_del:AttributeError")
mod.val = 30
print("mod_refill:", [read_mod_val(mod) for _ in range(4)])
"##;
    assert_differential_parity(script);
}

#[test]
fn attr_ic_fast_lanes_preserve_startup_diet() {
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
