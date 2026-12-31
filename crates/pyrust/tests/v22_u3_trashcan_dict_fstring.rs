//! Integration and differential parity tests for ChanyaVRC/pyrust#4375 (v22-U3):
//! 1. Trashcan TLS exemption for leaf/no-drop opaques and scalar vecs while
//!    preserving bounded-stack teardown on deeply nested containers.
//! 2. Runtime inline-int `BuildDict` fast path (`Unknown` key hint).
//! 3. Exact-`str` fast return in `exec_format_value`.

use std::process::Command;

fn find_cpython() -> Option<String> {
    if let Ok(p) = std::env::var("PYRUST_PYTHON") {
        return Some(p);
    }
    let known =
        r"C:\Users\alice\AppData\Roaming\uv\python\cpython-3.12.3-windows-x86_64-none\python.exe";
    if std::path::Path::new(known).exists() {
        return Some(known.to_string());
    }
    for cand in ["python3.12", "python3", "python"] {
        let mut cmd = Command::new(cand);
        cmd.args(["-c", "import sys; assert sys.version_info[:2] >= (3, 12)"])
            .env("PYTHONIOENCODING", "utf-8")
            .env("PYTHONUTF8", "1");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        if cmd.output().is_ok_and(|o| o.status.success()) {
            return Some(cand.to_string());
        }
    }
    None
}

fn assert_parity_with_cpython(code: &str, expected: &str) {
    let pyrust_out = run_bin(env!("CARGO_BIN_EXE_pyrust"), code);
    assert_eq!(pyrust_out, expected, "pyrust output mismatch");
    if let Some(cpy) = find_cpython() {
        let cpy_out = run_bin(&cpy, code);
        assert_eq!(pyrust_out, cpy_out, "pyrust vs CPython mismatch");
    }
}

fn run_bin(bin: &str, code: &str) -> String {
    let mut cmd = Command::new(bin);
    cmd.args(["-c", code])
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONUTF8", "1");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    let out = cmd.output().expect("spawn python binary");
    assert!(
        out.status.success(),
        "binary {bin} exited {:?}\nstdout:\n{}\nstderr:\n{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n")
}

#[test]
fn v22_u3_deep_nested_containers_and_scalar_pool_reuse() {
    let script = r#"
import threading

# Verify pooled scalar containers never retain stale elements across reuse.
for _ in range(200):
    xs = [1, 2, 3]
    del xs
    ys = []
    assert ys == [] and len(ys) == 0, ys

    d = {1: 2, 3: 4}
    del d
    d2 = {}
    assert d2 == {} and len(d2) == 0, d2

    s = {1, 2, "ab"}
    del s
    s2 = set()
    assert s2 == set() and len(s2) == 0, s2

    e = ValueError(123)
    assert e.args == (123,)
    del e

class Node:
    def __init__(self, nxt):
        self.nxt = nxt

def drop_in_worker(label, build):
    def work():
        obj = build()
        del obj
    t = threading.Thread(target=work)
    t.start()
    t.join()
    print("ok", label)

def nest_list():
    x = []
    for _ in range(200_000):
        x = [x]
    return x

def nest_tuple1():
    x = None
    for _ in range(200_000):
        x = (x,)
    return x

def nest_tuple2():
    x = None
    for _ in range(200_000):
        x = (1, x)
    return x

def nest_tuple3():
    x = None
    for _ in range(200_000):
        x = (1, 2, x)
    return x

def nest_exc():
    e = ValueError(0)
    for _ in range(100_000):
        e = ValueError(e)
    return e

def nest_dict():
    d = {}
    for _ in range(200_000):
        d = {1: d}
    return d

def nest_inst():
    n = None
    for _ in range(200_000):
        n = Node(n)
    return n

for label, fn in [
    ("list", nest_list),
    ("tuple1", nest_tuple1),
    ("tuple2", nest_tuple2),
    ("tuple3", nest_tuple3),
    ("exc", nest_exc),
    ("dict", nest_dict),
    ("inst", nest_inst),
]:
    drop_in_worker(label, fn)

# Scalar leaf exception/tuple/instance drops stay correct with live values.
class Box:
    def __init__(self, v):
        self.v = v

boxes = [Box(i) for i in range(50)]
assert [b.v for b in boxes[:3]] == [0, 1, 2]
print("done")
"#;
    let out = run_bin(env!("CARGO_BIN_EXE_pyrust"), script);
    let expected = "ok list\nok tuple1\nok tuple2\nok tuple3\nok exc\nok dict\nok inst\ndone\n";
    assert_eq!(out, expected);
}

#[test]
fn v22_u3_unknown_hint_build_dict_inline_int_parity() {
    let script = r#"
def make_int_dict(n):
    d = {n: n}
    return list(d.items()), type(next(iter(d))).__name__

print("pos", make_int_dict(42))
print("neg", make_int_dict(-7))
print("i48_min", make_int_dict(-(1 << 47)))
print("i48_max", make_int_dict((1 << 47) - 1))
print("i64_hi", make_int_dict(1 << 47))
print("i64_lo", make_int_dict(-(1 << 47) - 1))
print("big_hi", make_int_dict(1 << 100))
print("big_lo", make_int_dict(-(1 << 100)))

def dup_and_collisions():
    a, b, c = 1, 2, 1
    d_dup = {a: "x", b: "y", c: "z"}
    print("dup", list(d_dup.items()))

    k1, k2 = 1, True
    d_ib = {k1: "a", k2: "b"}
    print("int_bool", list(d_ib.items()), type(next(iter(d_ib))).__name__, d_ib[1], d_ib[True])

    k3, k4 = True, 1
    d_bi = {k3: "a", k4: "b"}
    print("bool_int", list(d_bi.items()), type(next(iter(d_bi))).__name__, d_bi[1], d_bi[True])

    z, f = 0, False
    d_zf = {z: "zero", f: "false"}
    d_fz = {f: "false", z: "zero"}
    print("zf", list(d_zf.items()), type(next(iter(d_zf))).__name__)
    print("fz", list(d_fz.items()), type(next(iter(d_fz))).__name__)

    class MyInt(int):
        pass

    m = MyInt(5)
    five = 5
    d_im = {five: "int", m: "sub"}
    d_mi = {m: "sub", five: "int"}
    print("im", list(d_im.items()), type(next(iter(d_im))).__name__)
    print("mi", list(d_mi.items()), type(next(iter(d_mi))).__name__)

    k_int, k_str, k_none, k_tup = 1, "s", None, (1, 2)
    d_mix = {k_int: 1, k_str: 2, k_none: 3, k_tup: 4}
    print("mix", list(d_mix.items()))

dup_and_collisions()

def unset_key(flag):
    if flag:
        k = 1
    return {k: 2}

def unset_val(flag):
    k = 1
    if flag:
        v = 2
    return {k: v}

for label, fn in [("unset_key", unset_key), ("unset_val", unset_val)]:
    try:
        fn(False)
        print(label, "NO_ERROR")
    except UnboundLocalError:
        print(label, "UnboundLocalError")
    except Exception as exc:
        print(label, type(exc).__name__, exc)
"#;
    let expected = "\
pos ([(42, 42)], 'int')
neg ([(-7, -7)], 'int')
i48_min ([(-140737488355328, -140737488355328)], 'int')
i48_max ([(140737488355327, 140737488355327)], 'int')
i64_hi ([(140737488355328, 140737488355328)], 'int')
i64_lo ([(-140737488355329, -140737488355329)], 'int')
big_hi ([(1267650600228229401496703205376, 1267650600228229401496703205376)], 'int')
big_lo ([(-1267650600228229401496703205376, -1267650600228229401496703205376)], 'int')
dup [(1, 'z'), (2, 'y')]
int_bool [(1, 'b')] int b b
bool_int [(True, 'b')] bool b b
zf [(0, 'false')] int
fz [(False, 'zero')] bool
im [(5, 'sub')] int
mi [(5, 'int')] MyInt
mix [(1, 1), ('s', 2), (None, 3), ((1, 2), 4)]
unset_key UnboundLocalError
unset_val UnboundLocalError
";
    assert_parity_with_cpython(script, expected);
}

#[test]
fn v22_u3_format_value_exact_str_and_subclass_parity() {
    let script = r#"
for s in ["", "ab", "-", "hello", "a" * 50, "日本語🎉"]:
    print("single", repr(f"{s}"), type(f"{s}").__name__)

a, b = "ab", "-"
print("multi", repr(f"{a}{b}{a}"))

class S(str):
    def __format__(self, spec):
        return "custom" if not spec else f"S:{spec}"

sx = S("x")
print("sub_fmt", f"{sx}", f"<{sx}>", f"{sx:>4}")

class S2(str):
    def __str__(self):
        return "from_str"

s2 = S2("raw")
print("sub_str", f"{s2}", f"{s2!s}", f"{s2!r}", f"{s2:5}")

def unset_single(flag):
    if flag:
        x = "ok"
    return f"{x}"

def unset_multi(flag):
    if flag:
        x = "ok"
    return f"prefix-{x}-suffix"

for label, fn in [("unset_single", unset_single), ("unset_multi", unset_multi)]:
    try:
        fn(False)
        print(label, "NO_ERROR")
    except UnboundLocalError:
        print(label, "UnboundLocalError")
    except Exception as exc:
        print(label, type(exc).__name__, exc)

for v in [0, 42, -7, 1 << 100, 1.5, True, False, None, [1, 2]]:
    print("non_str", f"{v}")

n = 12
t = "hi"
print("conv", f"{t!r}", f"{t!s}", f"{t!a}", f"{n:04d}", f"{n=}")

class BadFmt:
    def __format__(self, spec):
        return 123

try:
    _ = f"{BadFmt()}"
    print("bad_fmt", "NO_ERROR")
except TypeError:
    print("bad_fmt", "TypeError")
"#;
    let expected = "\
single '' str
single 'ab' str
single '-' str
single 'hello' str
single 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa' str
single '日本語🎉' str
multi 'ab-ab'
sub_fmt custom <custom> S:>4
sub_str from_str from_str 'raw' raw  
unset_single UnboundLocalError
unset_multi UnboundLocalError
non_str 0
non_str 42
non_str -7
non_str 1267650600228229401496703205376
non_str 1.5
non_str True
non_str False
non_str None
non_str [1, 2]
conv 'hi' hi 'hi' 0012 n=12
bad_fmt TypeError
";
    assert_parity_with_cpython(script, expected);
}
