//! `os.environ` hides Windows' `=C:` drive-cwd variables (so `copy -> clear ->
//! update` and `mock.patch.dict` round-trip), and an `=` inside a name is a
//! `ValueError`/`KeyError`/`False` rather than a `remove_var` panic. Expected
//! values were taken from CPython 3.12.3.

use std::process::Command;

fn run(code: &str) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_pyrust"))
        .env("=C:", "C:\\")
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

#[cfg(windows)]
#[test]
fn hidden_drive_variables_survive_copy_clear_update_and_patch_dict() {
    let out = run("import os, unittest.mock as m\n\
         print([k for k in os.environ if k.startswith('=')], len(os.environ) == len(os.environ.items()))\n\
         c = os.environ.copy(); os.environ.clear(); os.environ.update(c)\n\
         print(len(os.environ) == len(c))\n\
         with m.patch.dict(os.environ, {'PYRUST_X': '1'}): print(os.environ['PYRUST_X'])\n\
         print('PYRUST_X' in os.environ, len(os.environ) == len(c))");
    assert_eq!(out, "[] True\nTrue\n1\nFalse True");
}

#[test]
fn equals_inside_a_name_is_rejected_without_panicking() {
    let out = run("import os\n\
         def t(f):\n\
        \x20   try: print(repr(f()))\n\
        \x20   except BaseException as e: print(type(e).__name__, e)\n\
         t(lambda: os.environ['A=B'])\n\
         t(lambda: 'A=B' in os.environ)\n\
         t(lambda: os.environ.pop('A=B', 5))\n\
         t(lambda: os.environ.__delitem__('A=B'))\n\
         t(lambda: os.environ.__setitem__('A=B', '1'))");
    assert_eq!(
        out,
        "KeyError 'A=B'\nFalse\n5\nValueError illegal environment variable name\n\
         ValueError illegal environment variable name"
    );
}

#[test]
fn multibyte_leading_char_and_embedded_equals_follow_cpython() {
    let out = run("import os\n\
         def t(f):\n\
        \x20   try: print(repr(f()))\n\
        \x20   except BaseException as e: print(type(e).__name__, e)\n\
         t(lambda: os.environ.__setitem__('é=B', '1'))\n\
         t(lambda: os.putenv('é=B', '1'))\n\
         os.environ['A'] = 'B=C'\n\
         t(lambda: ('A=B' in os.environ, os.environ.get('A=B'), os.getenv('A=B'), os.environ['A']))\n\
         t(lambda: os.environ['A=B'])\n\
         t(lambda: os.environ.pop('A=B', 7))\n\
         t(lambda: os.getenv('A=B', 'd'))");
    assert_eq!(
        out,
        "ValueError illegal environment variable name\n\
         ValueError illegal environment variable name\n\
         (False, None, None, 'B=C')\nKeyError 'A=B'\n7\n'd'"
    );
}

#[cfg(windows)]
#[test]
fn hidden_drive_variables_are_absent_from_every_environ_lookup() {
    let out = run("import os\n\
         def t(f):\n\
        \x20   try: print(repr(f()))\n\
        \x20   except BaseException as e: print(type(e).__name__, e)\n\
         t(lambda: '=C:' in os.environ)\n\
         t(lambda: os.environ['=C:'])\n\
         t(lambda: os.environ.get('=C:'))\n\
         t(lambda: os.getenv('=C:'))\n\
         t(lambda: os.environ.pop('=C:', 7))\n\
         t(lambda: os.environ.pop('=C:'))\n\
         t(lambda: os.environ.__delitem__('=C:'))");
    assert_eq!(
        out,
        "False\nKeyError '=C:'\nNone\nNone\n7\nKeyError '=C:'\nOSError [Errno 22] Invalid argument"
    );
}

/// Writes to a leading-`=` name fail the same way through every entry point
/// (CPython 3.12.3: `OSError(EINVAL)` from `_wputenv`), instead of succeeding
/// and then reading back as `KeyError`.
#[cfg(windows)]
#[test]
fn leading_equals_writes_fail_consistently() {
    let out = run("import os\n\
         def t(f):\n\
        \x20   try: print(repr(f()))\n\
        \x20   except BaseException as e: print(type(e).__name__, e)\n\
         t(lambda: os.putenv('=X', '1'))\n\
         t(lambda: os.unsetenv('=X'))\n\
         t(lambda: os.environ.__setitem__('=X', '1'))\n\
         t(lambda: os.environ.setdefault('=X', '1'))\n\
         t(lambda: os.environ.__delitem__('=X'))\n\
         t(lambda: ('=X' in os.environ, os.getenv('=X')))");
    let einval = "OSError [Errno 22] Invalid argument";
    assert_eq!(
        out,
        format!("{einval}\n{einval}\n{einval}\n{einval}\n{einval}\n(False, None)")
    );
}
