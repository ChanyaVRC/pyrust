//! Every `builtin_function_or_method` exposes `__text_signature__`, `None`
//! when CPython has no C signature for it (#4334 S7; `tools/gen_text_signatures.py`
//! reads the attribute on every module-level builtin).

use std::env;
use std::process::Command;

#[test]
fn module_level_builtins_expose_text_signature_even_without_a_table_row() {
    let code = r#"
import functools, math, posixpath, sys, types

# Known C signatures stay exact.
assert math.sin.__text_signature__ == "($module, x, /)", math.sin.__text_signature__
assert math.log.__text_signature__ is None

# Callables with no row in the C-signature table answer None, not AttributeError.
for fn in (posixpath.join, sys.__interactivehook__, functools.cache, functools.wraps):
    assert isinstance(fn, types.BuiltinFunctionType), fn
    assert fn.__text_signature__ is None, fn
print("ok")
"#;
    let out = Command::new(env!("CARGO_BIN_EXE_pyrust"))
        .args(["-c", code])
        .output()
        .expect("spawn pyrust");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "ok");
}
