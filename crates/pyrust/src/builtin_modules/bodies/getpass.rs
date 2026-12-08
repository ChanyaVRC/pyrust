// `getpass` module — 100% native Rust implementation (issue #3253).
//
// Provides:
// - `GetPassWarning(UserWarning)`
// - `getpass(prompt='Password: ', stream=None)` — disables terminal echo on
//   interactive TTYs (Unix `termios` / Windows `SetConsoleMode`) and falls back
//   cleanly to `GetPassWarning` + `sys.stdin.readline()` when stdin is
//   redirected or non-TTY, matching CPython 3.12 identically for headless tests.
// - `getuser()` — checks `LOGNAME`, `USER`, `LNAME`, `USERNAME` environment
//   variables (with Unix `getpwuid(getuid())` fallback), matching CPython 3.12.
//
// Reference: <https://docs.python.org/3/library/getpass.html>

use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::PyValue;
use crate::interpreter::{ExpandedCallArg, Interpreter, render_instance_str, values_are_identical};
use crate::value::{Value, ValueKind};

fn write_and_flush(interp: &mut Interpreter, stream: &Value, text: &str) -> Result<()> {
    let write_fn = interp.get_attr(stream, "write")?;
    let _ = interp.call_function_expanded(
        write_fn,
        &[ExpandedCallArg {
            name: None,
            value: Value::string(text),
        }],
    )?;
    if let Ok(flush_fn) = interp.get_attr(stream, "flush") {
        let _ = interp.call_function_expanded(flush_fn, &[])?;
    }
    Ok(())
}

fn is_default_stdin(interp: &mut Interpreter, sys_mod: &Value, stdin: &Value) -> bool {
    if let Ok(dunder_stdin) = interp.get_attr(sys_mod, "__stdin__")
        && !values_are_identical(stdin, &dunder_stdin)
    {
        return false;
    }
    matches!(
        pyrust_builtins::file::default_stdio_kind(stdin),
        Some(pyrust_builtins::file::StdioKind::Stdin)
    )
}

#[cfg(unix)]
fn try_read_tty_password(
    interp: &mut Interpreter,
    stream: &Value,
    prompt: &str,
) -> Result<Option<String>> {
    use std::io::BufRead;
    if unsafe { libc::isatty(libc::STDIN_FILENO) } == 0 {
        return Ok(None);
    }
    let mut old_termios: libc::termios = unsafe { std::mem::zeroed() };
    if unsafe { libc::tcgetattr(libc::STDIN_FILENO, &mut old_termios) } != 0 {
        return Ok(None);
    }
    let mut no_echo = old_termios;
    no_echo.c_lflag &= !libc::ECHO;
    if unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &no_echo) } != 0 {
        return Ok(None);
    }

    let read_res = (|| -> Result<String> {
        write_and_flush(interp, stream, prompt)?;
        let mut line = String::new();
        let stdin = std::io::stdin();
        let n = stdin
            .lock()
            .read_line(&mut line)
            .map_err(|e| PyError::from_io_error(&e, None))?;
        let _ = write_and_flush(interp, stream, "\n");
        if n == 0 {
            return Err(PyError::named("EOFError", ""));
        }
        while line.ends_with('\n') || line.ends_with('\r') {
            line.pop();
        }
        Ok(line)
    })();

    unsafe {
        libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &old_termios);
    }
    read_res.map(Some)
}

#[cfg(windows)]
fn try_read_tty_password(
    interp: &mut Interpreter,
    stream: &Value,
    prompt: &str,
) -> Result<Option<String>> {
    use std::io::BufRead;
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Console::{
        ENABLE_ECHO_INPUT, GetConsoleMode, GetStdHandle, STD_INPUT_HANDLE, SetConsoleMode,
    };

    let handle = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Ok(None);
    }
    let mut old_mode: u32 = 0;
    if unsafe { GetConsoleMode(handle, &mut old_mode) } == 0 {
        return Ok(None);
    }
    if unsafe { SetConsoleMode(handle, old_mode & !ENABLE_ECHO_INPUT) } == 0 {
        return Ok(None);
    }

    let read_res = (|| -> Result<String> {
        write_and_flush(interp, stream, prompt)?;
        let mut line = String::new();
        let stdin = std::io::stdin();
        let n = stdin
            .lock()
            .read_line(&mut line)
            .map_err(|e| PyError::from_io_error(&e, None))?;
        let _ = write_and_flush(interp, stream, "\n");
        if n == 0 {
            return Err(PyError::named("EOFError", ""));
        }
        while line.ends_with('\n') || line.ends_with('\r') {
            line.pop();
        }
        Ok(line)
    })();

    unsafe {
        SetConsoleMode(handle, old_mode);
    }
    read_res.map(Some)
}

fn emit_getpass_warning(interp: &mut Interpreter) -> Result<()> {
    let warnings_mod = interp.load_module("warnings")?;
    let warn_fn = interp.get_attr(&warnings_mod, "warn")?;
    let getpass_mod = interp.load_module("getpass")?;
    let warn_cls = interp.get_attr(&getpass_mod, "GetPassWarning")?;
    let _ = interp.call_function_expanded(
        warn_fn,
        &[
            ExpandedCallArg {
                name: None,
                value: Value::string("Can not control echo on the terminal."),
            },
            ExpandedCallArg {
                name: None,
                value: warn_cls,
            },
            ExpandedCallArg {
                name: Some("stacklevel".to_string()),
                value: Value::int(2),
            },
        ],
    )?;
    Ok(())
}

fn resolve_stream(interp: &mut Interpreter, sys_mod: &Value, stream: &Value) -> Result<Value> {
    if stream.is_none() || !interp.truthy_value(stream)? {
        interp.get_attr(sys_mod, "stderr")
    } else {
        Ok(stream.clone())
    }
}

fn raw_input_impl(
    interp: &mut Interpreter,
    prompt: &Value,
    stream: &Value,
    input: &Value,
) -> Result<Value> {
    let sys_mod = interp.load_module("sys")?;
    let out_stream = resolve_stream(interp, &sys_mod, stream)?;
    let in_stream = if input.is_none() || !interp.truthy_value(input)? {
        interp.get_attr(&sys_mod, "stdin")?
    } else {
        input.clone()
    };
    let prompt_str = render_instance_str(interp, prompt)?;
    if !prompt_str.is_empty() {
        write_and_flush(interp, &out_stream, &prompt_str)?;
    }
    let readline_fn = interp.get_attr(&in_stream, "readline")?;
    let line_val = interp.call_function_expanded(readline_fn, &[])?;
    let line_str = match line_val.kind() {
        ValueKind::Str(s) => s.to_string(),
        ValueKind::Bytes(b) => String::from_utf8_lossy(b).into_owned(),
        _ => {
            return Err(PyError::named(
                "TypeError",
                "stdin.readline() did not return a string",
            ));
        }
    };
    if line_str.is_empty() {
        return Err(PyError::named("EOFError", ""));
    }
    let trimmed = line_str
        .strip_suffix("\r\n")
        .or_else(|| line_str.strip_suffix('\n'))
        .or_else(|| line_str.strip_suffix('\r'))
        .unwrap_or(&line_str);
    Ok(Value::string(trimmed))
}

fn fallback_getpass_impl(
    interp: &mut Interpreter,
    prompt: &Value,
    stream: &Value,
) -> Result<Value> {
    emit_getpass_warning(interp)?;
    let sys_mod = interp.load_module("sys")?;
    let out_stream = resolve_stream(interp, &sys_mod, stream)?;
    write_and_flush(
        interp,
        &out_stream,
        "Warning: Password input may be echoed.\n",
    )?;
    raw_input_impl(interp, prompt, &out_stream, &Value::none())
}

fn call_fallback_getpass(interp: &mut Interpreter, prompt: Value, stream: Value) -> Result<Value> {
    if let Ok(getpass_mod) = interp.load_module("getpass")
        && let Ok(fallback_fn) = interp.get_attr(&getpass_mod, "fallback_getpass")
    {
        return interp.call_function_expanded(
            fallback_fn,
            &[
                ExpandedCallArg {
                    name: None,
                    value: prompt,
                },
                ExpandedCallArg {
                    name: None,
                    value: stream,
                },
            ],
        );
    }
    fallback_getpass_impl(interp, &prompt, &stream)
}

/// Bind `getpass.getpass` to the platform-appropriate implementation
/// (`win_getpass` on Windows, `unix_getpass` on Unix, `fallback_getpass`
/// otherwise), matching CPython 3.12.3's `Lib/getpass.py`.
pub(crate) fn prepare_module(module: &Value) {
    let ValueKind::PyModule(mod_rc) = module.kind() else {
        return;
    };
    #[cfg(windows)]
    let target = "win_getpass";
    #[cfg(all(unix, not(windows)))]
    let target = "unix_getpass";
    #[cfg(not(any(windows, unix)))]
    let target = "fallback_getpass";

    let bound = mod_rc.borrow().attrs.get(target).cloned();
    if let Some(func) = bound {
        mod_rc.borrow_mut().insert_attr("getpass".to_string(), func);
    }
}

pyrust_module! {
    constants {
        "__all__" => Value::list(vec![
            Value::string("getpass"),
            Value::string("getuser"),
            Value::string("GetPassWarning"),
        ]),
    }

    /// Warning raised when password input may be echoed.
    exception GetPassWarning(UserWarning);

    /// Prompt for a password, with echo turned off, using Unix termios.
    fn unix_getpass(
        #[default(PyValue(Value::string("Password: ")))] prompt: PyValue,
        #[default(PyValue(Value::none()))] stream: PyValue,
    ) -> Result<Value> {
        let sys_mod = _interp.load_module("sys")?;
        let stdin = _interp.get_attr(&sys_mod, "stdin")?;
        #[cfg(unix)]
        {
            let out_stream = resolve_stream(_interp, &sys_mod, &stream.0)?;
            if is_default_stdin(_interp, &sys_mod, &stdin) {
                let prompt_str = render_instance_str(_interp, &prompt.0)?;
                if let Some(pw) = try_read_tty_password(_interp, &out_stream, &prompt_str)? {
                    return Ok(Value::string(pw));
                }
            }
            let passwd = call_fallback_getpass(_interp, prompt.0, stream.0)?;
            let _ = write_and_flush(_interp, &out_stream, "\n");
            Ok(passwd)
        }
        #[cfg(not(unix))]
        {
            let _ = (&sys_mod, &stdin);
            call_fallback_getpass(_interp, prompt.0, stream.0)
        }
    }

    /// Prompt for password with echo off, using Windows console control.
    fn win_getpass(
        #[default(PyValue(Value::string("Password: ")))] prompt: PyValue,
        #[default(PyValue(Value::none()))] stream: PyValue,
    ) -> Result<Value> {
        let sys_mod = _interp.load_module("sys")?;
        let stdin = _interp.get_attr(&sys_mod, "stdin")?;
        #[cfg(windows)]
        if is_default_stdin(_interp, &sys_mod, &stdin) {
            let out_stream = resolve_stream(_interp, &sys_mod, &stream.0)?;
            let prompt_str = render_instance_str(_interp, &prompt.0)?;
            if let Some(pw) = try_read_tty_password(_interp, &out_stream, &prompt_str)? {
                return Ok(Value::string(pw));
            }
        }
        #[cfg(not(windows))]
        let _ = (&sys_mod, &stdin);
        call_fallback_getpass(_interp, prompt.0, stream.0)
    }

    /// Fallback password prompt that warns that input may be echoed.
    fn fallback_getpass(
        #[default(PyValue(Value::string("Password: ")))] prompt: PyValue,
        #[default(PyValue(Value::none()))] stream: PyValue,
    ) -> Result<Value> {
        fallback_getpass_impl(_interp, &prompt.0, &stream.0)
    }

    /// Internal helper to read a raw line without readline history.
    fn _raw_input(
        #[default(PyValue(Value::string("")))] prompt: PyValue,
        #[default(PyValue(Value::none()))] stream: PyValue,
        #[default(PyValue(Value::none()))] input: PyValue,
    ) -> Result<Value> {
        raw_input_impl(_interp, &prompt.0, &stream.0, &input.0)
    }

    /// Return the login name of the current user.
    fn getuser() -> Result<Value> {
        for var in ["LOGNAME", "USER", "LNAME", "USERNAME"] {
            if let Ok(val) = std::env::var(var)
                && !val.is_empty()
            {
                return Ok(Value::string(val));
            }
        }
        #[cfg(unix)]
        {
            let uid = unsafe { libc::getuid() };
            let pw = unsafe { libc::getpwuid(uid) };
            if !pw.is_null() {
                let name_ptr = unsafe { (*pw).pw_name };
                if !name_ptr.is_null() {
                    let cstr = unsafe { std::ffi::CStr::from_ptr(name_ptr) };
                    return Ok(Value::string(cstr.to_string_lossy()));
                }
            }
            Err(PyError::named("KeyError", format!("getpwuid(): uid not found: {uid}")))
        }
        #[cfg(not(unix))]
        {
            Err(PyError::named(
                "OSError",
                "No username set in the environment",
            ))
        }
    }
}
