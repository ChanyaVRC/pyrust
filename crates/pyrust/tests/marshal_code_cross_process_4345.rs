//! #4345: `marshal.loads(marshal.dumps(code))` must yield an executable code
//! object in a *fresh process*.
//!
//! `co_code` is an opaque token into a per-process registry of compiled
//! bodies, so an in-process round trip always worked while a second process
//! failed with `exec() code object has no executable bytecode` — the second
//! `pyrust -m pytest` run reloads the first run's rewritten-assertion `.pyc`.
//! Only spawning the real binary twice can observe that.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::{env, fs, process};

/// A scratch directory removed on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = env::temp_dir().join(format!("pyrust_marshal_4345_{name}_{}", process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn pyrust(dir: &Path, code: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_pyrust"))
        .current_dir(dir)
        .args(["-c", code])
        .output()
        .expect("run pyrust")
}

fn run_ok(dir: &Path, code: &str) -> String {
    let out = pyrust(dir, code);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .replace("\r\n", "\n")
}

/// Process 1 compiles `name`'s source and marshals it; process 2 loads the
/// bytes and executes them.
fn cross_process(dir: &Path, write: &str, read: &str) -> String {
    run_ok(dir, write);
    run_ok(dir, read)
}

#[test]
fn exec_code_with_nested_scopes_runs_in_a_fresh_process() {
    let dir = Scratch::new("nested");
    let out = cross_process(
        &dir.0,
        "import marshal\n\
         src = '''\n\
         def outer(n):\n\
        \x20   total = 0\n\
        \x20   def add(k):\n\
        \x20       nonlocal total\n\
        \x20       total += k\n\
        \x20       return total\n\
        \x20   return [add(i) for i in range(n)]\n\
         class C:\n\
        \x20   x = outer(4)\n\
         def gen():\n\
        \x20   yield from (1, 2)\n\
         async def co():\n\
        \x20   return 5\n\
         result = (C.x, list(gen()), co.__code__.co_flags & 0x80 != 0)\n\
         '''\n\
         open('code.bin', 'wb').write(marshal.dumps(compile(src, 'mod.py', 'exec')))",
        "import marshal\n\
         co = marshal.loads(open('code.bin', 'rb').read())\n\
         ns = {}\n\
         exec(co, ns)\n\
         print(co.co_filename, ns['result'])",
    );
    assert_eq!(out, "mod.py ([0, 1, 3, 6], [1, 2], True)");
}

#[test]
fn eval_and_single_modes_survive_a_fresh_process() {
    let dir = Scratch::new("modes");
    let out = cross_process(
        &dir.0,
        "import marshal\n\
         blob = (marshal.dumps(compile('a * 6', '<e>', 'eval')),\n\
        \x20       marshal.dumps(compile('b = 3\\n', '<s>', 'single')))\n\
         open('code.bin', 'wb').write(marshal.dumps(blob))",
        "import marshal\n\
         ev, si = (marshal.loads(b) for b in marshal.loads(open('code.bin', 'rb').read()))\n\
         ns = {'a': 7}\n\
         exec(si, ns)\n\
         print(eval(ev, ns), ns['b'])",
    );
    assert_eq!(out, "42 3");
}

/// What pytest's assertion rewriter writes into a `.pyc`: an `ast` tree whose
/// names are not identifiers (`@py_builtins`) and whose `lineno`s are its own.
#[test]
fn compiled_ast_with_synthetic_names_and_linenos_runs_in_a_fresh_process() {
    let dir = Scratch::new("ast");
    let out = cross_process(
        &dir.0,
        "import ast, marshal\n\
         tree = ast.parse('import builtins as _b\\nvalue = _b.len([1, 2])\\n\\n\\nboom = 1/0\\n')\n\
         tree.body[0].names[0].asname = '@py_builtins'\n\
         tree.body[1].value.func.value.id = '@py_builtins'\n\
         for node in ast.walk(tree):\n\
        \x20   if hasattr(node, 'lineno'):\n\
        \x20       node.lineno = node.end_lineno = node.lineno + 100\n\
         open('code.bin', 'wb').write(marshal.dumps(compile(tree, 'rewritten.py', 'exec')))",
        "import marshal, traceback\n\
         co = marshal.loads(open('code.bin', 'rb').read())\n\
         ns = {}\n\
         try:\n\
        \x20   exec(co, ns)\n\
         except ZeroDivisionError as exc:\n\
        \x20   print(traceback.extract_tb(exc.__traceback__)[-1].lineno)\n\
         print(ns['value'], ns['@py_builtins'].__name__)",
    );
    assert_eq!(out, "105\n2 builtins");
}

#[test]
fn recompiled_code_keeps_the_token_co_code() {
    let dir = Scratch::new("token");
    let out = cross_process(
        &dir.0,
        "import marshal\n\
         co = compile('x = 1\\ndef f(a): return a + x\\n', 'm.py', 'exec')\n\
         open('code.bin', 'wb').write(marshal.dumps(co))",
        "import marshal\n\
         co = marshal.loads(open('code.bin', 'rb').read())\n\
         ns = {}\n\
         exec(co, ns)\n\
         print(ns['f'](2), isinstance(co.co_code, bytes), len(co.co_code), co.co_names)",
    );
    assert_eq!(out, "3 True 16 ('x', 'f')");
}

/// Marshal input is untrusted: a damaged PyRust payload, or a stream cut
/// anywhere, must raise rather than panic or abort.
#[test]
fn damaged_pyrust_payload_raises_instead_of_crashing() {
    let dir = Scratch::new("corrupt");
    let out = cross_process(
        &dir.0,
        "import marshal\n\
         open('code.bin', 'wb').write(marshal.dumps(compile('v = 1', 'm.py', 'exec')))",
        "import marshal\n\
         good = open('code.bin', 'rb').read()\n\
         marker = good.index(b'PRSRC')\n\
         count_at = marker + 6 + 3 + 4\n\
         count_at += 4 + int.from_bytes(good[count_at:count_at + 4], 'little')\n\
         cases = {\n\
        \x20   'bad utf-8': good.replace(b'v = 1', b'v = \\xff'),\n\
        \x20   'bad syntax': good.replace(b'v = 1', b'v = ('),\n\
        \x20   'huge count': good[:count_at] + b'\\xff' * 4 + good[count_at + 4:],\n\
        \x20   'unknown version': good[:marker + 5] + b'\\x7f' + good[marker + 6:],\n\
         }\n\
         for step in range(len(good)):\n\
        \x20   cases['cut %d' % step] = good[:step]\n\
         survived = []\n\
         for name, blob in cases.items():\n\
        \x20   try:\n\
        \x20       marshal.loads(blob)\n\
        \x20   except (ValueError, EOFError):\n\
        \x20       pass\n\
        \x20   else:\n\
        \x20       survived.append(name)\n\
         print(survived, len(cases))",
    );
    assert!(out.starts_with("[] "), "{out}");
}

/// `co_code` ignores constants, so `x = 'A'` and `x = 'B'` share a token:
/// loading must not hand back whichever body the registry holds first.
#[test]
fn same_shape_code_with_other_constants_is_not_swapped_in_process() {
    let dir = Scratch::new("collide_local");
    let out = run_ok(
        &dir.0,
        "import marshal\n\
         a = compile(\"x = 'A'\", 'm.py', 'exec')\n\
         b = compile(\"x = 'B'\", 'm.py', 'exec')\n\
         ns = {}\n\
         exec(marshal.loads(marshal.dumps(b)), ns)\n\
         print(ns['x'])",
    );
    assert_eq!(out, "B");
}

#[test]
fn same_shape_code_with_other_constants_is_not_swapped_across_processes() {
    let dir = Scratch::new("collide_fresh");
    let out = cross_process(
        &dir.0,
        "import marshal\n\
         open('code.bin', 'wb').write(marshal.dumps(compile(\"x = 'B'\", 'm.py', 'exec')))",
        "import marshal\n\
         a = compile(\"x = 'A'\", 'm.py', 'exec')\n\
         ns = {}\n\
         exec(marshal.loads(open('code.bin', 'rb').read()), ns)\n\
         print(ns['x'], a.co_consts)",
    );
    assert_eq!(out, "B ('A',)");
}

/// The `SyntaxWarning` for `"\d"` belongs to `compile()`; CPython's
/// `marshal.loads` never reparses, so it neither warns nor fails `-W error`.
#[test]
fn loading_never_replays_syntax_warnings() {
    let dir = Scratch::new("warn");
    run_ok(
        &dir.0,
        "import marshal\n\
         open('code.bin', 'wb').write(marshal.dumps(compile('s = \"\\\\d\"\\n', 'w.py', 'exec')))",
    );
    let read = "import marshal\n\
                ns = {}\n\
                with open('code.bin', 'rb') as f:\n\
                \x20   exec(marshal.loads(f.read()), ns)\n\
                print(ns['s'])";
    for flags in [&[][..], &["-W", "error"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_pyrust"))
            .current_dir(&dir.0)
            .args(flags)
            .args(["-c", read])
            .output()
            .expect("run pyrust");
        assert!(out.status.success(), "{flags:?}: {out:?}");
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "\\d");
        assert!(out.stderr.is_empty(), "{flags:?}: {out:?}");
    }
}
