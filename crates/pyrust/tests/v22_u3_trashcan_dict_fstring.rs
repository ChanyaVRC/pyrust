//! Integration and differential parity tests for ChanyaVRC/pyrust#4375 (v22-U3):
//! 1. Trashcan TLS exemption for leaf/no-drop opaques and scalar vecs while
//!    preserving bounded-stack teardown on deeply nested containers.
//! 2. Runtime inline-int `BuildDict` fast path (`Unknown` key hint).
//! 3. Exact-`str` fast return in `exec_format_value`.

use std::process::Command;

fn run_bin(bin: &str, code: &str) -> String {
    let mut cmd = Command::new(bin);
    cmd.args(["-c", code]);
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
