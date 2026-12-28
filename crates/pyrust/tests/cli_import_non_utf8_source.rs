//! Importing a module whose source is not valid UTF-8 names the file in the
//! `SyntaxError`, as the main-script path does.

use std::process::Command;

#[test]
fn non_utf8_import_syntax_error_names_the_module_file() {
    let out = Command::new(env!("CARGO_BIN_EXE_pyrust"))
        .args([
            "-c",
            "import os, sys, tempfile\n\
             d = tempfile.mkdtemp()\n\
             open(os.path.join(d, 'brokenmod4337.py'), 'wb').write(b'x = \"\\xff\"\\n')\n\
             sys.path.insert(0, d)\n\
             try:\n\
            \x20   import brokenmod4337\n\
             except SyntaxError as e:\n\
            \x20   print('brokenmod4337.py' in e.msg)",
        ])
        .output()
        .expect("run pyrust");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        "True",
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
