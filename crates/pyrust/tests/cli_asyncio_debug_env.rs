//! `PYTHONASYNCIODEBUG` / `-X dev` set the initial `loop.get_debug()`, and
//! `-E` / `-I` ignore the variable (`asyncio.coroutines._is_debug_mode`).
//! Expected values were taken from CPython 3.12.3, where any non-empty value,
//! `0` included, enables debug mode.

use std::process::Command;

fn get_debug(env: Option<&str>, flags: &[&str]) -> String {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_pyrust"));
    cmd.env_remove("PYTHONASYNCIODEBUG")
        .env_remove("PYTHONDEVMODE");
    if let Some(value) = env {
        cmd.env("PYTHONASYNCIODEBUG", value);
    }
    let out = cmd
        .args(flags)
        .args([
            "-c",
            "import asyncio; l = asyncio.new_event_loop(); print(l.get_debug()); l.close()",
        ])
        .output()
        .expect("run pyrust");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[test]
fn environment_variable_enables_debug_unless_empty_or_ignored() {
    assert_eq!(get_debug(None, &[]), "False");
    assert_eq!(get_debug(Some(""), &[]), "False");
    for value in ["1", "0", "x"] {
        assert_eq!(get_debug(Some(value), &[]), "True", "value {value:?}");
        assert_eq!(get_debug(Some(value), &["-E"]), "False", "-E {value:?}");
        assert_eq!(get_debug(Some(value), &["-I"]), "False", "-I {value:?}");
    }
}

#[test]
fn dev_mode_enables_debug_even_when_the_environment_is_ignored() {
    assert_eq!(get_debug(None, &["-X", "dev"]), "True");
    assert_eq!(get_debug(Some("1"), &["-X", "dev", "-E"]), "True");
}

#[test]
fn run_and_set_debug_still_override_the_environment() {
    let out = Command::new(env!("CARGO_BIN_EXE_pyrust"))
        .env("PYTHONASYNCIODEBUG", "1")
        .args([
            "-c",
            "import asyncio\n\
             async def m(): return asyncio.get_running_loop().get_debug()\n\
             print(asyncio.run(m()), asyncio.run(m(), debug=False))",
        ])
        .output()
        .expect("run pyrust");
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "True False");
}
