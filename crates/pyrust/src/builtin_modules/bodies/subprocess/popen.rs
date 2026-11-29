//! `Popen`: construction (`__init__` with `_get_handles` and
//! `_execute_child`), the context manager, `communicate` / `_communicate`,
//! `poll` / `_internal_poll`, `wait` / `_wait` and the signal methods.
//!
//! As in the source, the methods call each other through the instance
//! (`self.wait()`, `self._internal_poll()`, ...) and read the module globals
//! at call time, so subclasses and patched globals behave as in CPython.
//! Blocking waits and pipe I/O run with the GIL released.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::sync::Arc;
use std::time::{Duration, Instant};

use pyrust_core::BuiltinState;

use crate::ast::BinaryOp;
use crate::builtin_modules::macros::native_state;
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{Value, ValueKind};

use super::args::{self, bind};
use super::pipes::{self, Drain, Feed, PipeCodec};
use super::process::{self, Poll, ProcHandle, SpawnSpec, StdioSpec};
use super::support::{
    attr, builtin, call, catch, compare, format_text, global, imported, int_i64, is_int, is_str,
    isinstance, method, method_kw, monotonic, percent, py_eq, py_or, raise_global, repr_of,
    set_attr, small_int, str_text, timeout_seconds, truthy, try_except, type_error, type_name,
    value_error,
};

const STATE_NAME: &str = "Popen";

/// The native part of a `Popen`: the child process, and the stdin writer
/// thread of a `communicate()` that timed out before the input was written.
pub(super) struct PopenState {
    proc: Arc<ProcHandle>,
    feed: Option<Arc<Feed>>,
}

fn proc_of(this: &Value) -> Result<Arc<ProcHandle>> {
    native_state::with_native_state::<PopenState, _>(this, STATE_NAME, |s| Ok(Arc::clone(&s.proc)))
}

// ---------------------------------------------------------------------------
// __init__
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum Role {
    Stdin,
    Stdout,
    Stderr,
}

/// `_get_handles` for one stream: `None`, `PIPE`, `DEVNULL`, `STDOUT` (as
/// `stderr`), an `int` file descriptor, or an object with `fileno()`.
fn stdio_spec(interp: &mut Interpreter, value: &Value, role: Role) -> Result<StdioSpec> {
    if value.is_none() {
        return Ok(StdioSpec::Inherit);
    }
    if py_eq(interp, value, &global("PIPE")?)? {
        return Ok(StdioSpec::Pipe);
    }
    if matches!(role, Role::Stderr) && py_eq(interp, value, &global("STDOUT")?)? {
        return Ok(StdioSpec::Stdout);
    }
    if py_eq(interp, value, &global("DEVNULL")?)? {
        return Ok(StdioSpec::DevNull);
    }
    let fd = if is_int(value) {
        value.clone()
    } else {
        // Assuming file-like object
        method(interp, value, "fileno", &[])?
    };
    match int_i64(&fd) {
        Some(fd) => Ok(StdioSpec::Fd(fd)),
        None if is_int(&fd) => Err(super::support::ebadf()),
        None => Err(type_error(format!(
            "an integer is required (got type {})",
            type_name(&fd)
        ))),
    }
}

/// The text settings of the pipes (`TextIOWrapper(encoding=, errors=)`).
fn pipe_codec(text_mode: bool, encoding: &Value, errors: &Value) -> Result<PipeCodec> {
    if !text_mode {
        return Ok(PipeCodec {
            is_binary: true,
            encoding: "utf-8".to_string(),
            encoding_display: "utf-8".to_string(),
            errors: "strict".to_string(),
        });
    }
    let enc = match str_text(encoding) {
        Some(enc) => enc,
        None if encoding.is_none() => "utf-8".to_string(),
        None => {
            return Err(type_error(format!(
                "TextIOWrapper() argument 'encoding' must be str or None, not {}",
                type_name(encoding)
            )));
        }
    };
    let errs = match str_text(errors) {
        Some(errs) => errs,
        None if errors.is_none() => "strict".to_string(),
        None => {
            return Err(type_error(format!(
                "TextIOWrapper() argument 'errors' must be str or None, not {}",
                type_name(errors)
            )));
        }
    };
    let (effective, shown) = pipes::validate_encoding(&enc, &errs)?;
    Ok(PipeCodec {
        is_binary: false,
        encoding: effective,
        encoding_display: shown,
        errors: errs,
    })
}

/// `hasattr(os, name)` for the `os.setregid` / `os.setgroups` /
/// `os.setreuid` support checks.  The child applies the ids through libc
/// directly, so every POSIX platform supports them (pyrust's `os` has no
/// `setgroups`, which CPython's has wherever `fork_exec` exists).
fn os_has(interp: &mut Interpreter, name: &str) -> Result<bool> {
    if cfg!(unix) {
        return Ok(true);
    }
    let os = imported(interp, "os")?;
    crate::builtin_modules::bz2::support::hasattr(interp, &os, name)
}

/// `type(value)` as `format()` prints it (`<class 'float'>`).
fn class_repr(interp: &mut Interpreter, value: &Value) -> Result<String> {
    let cls = crate::interpreter::value_class(value);
    repr_of(interp, &cls)
}

/// `grp.getgrnam(name).gr_gid` / `pwd.getpwnam(name).pw_uid`.
fn lookup_id(
    interp: &mut Interpreter,
    module: &str,
    func: &str,
    field: &str,
    name: &Value,
    missing: &str,
) -> Result<Value> {
    let module = match try_except(interp, "ImportError", |interp| interp.load_module(module))? {
        Ok(module) => module,
        Err(_) => return Err(value_error(missing.to_string())),
    };
    let entry = method(interp, &module, func, std::slice::from_ref(name))?;
    attr(interp, &entry, field)
}

/// A non-negative group / user id.
fn checked_id(interp: &mut Interpreter, id: &Value, what: &str) -> Result<Value> {
    if compare(interp, id, BinaryOp::Lt, &Value::int(0))? {
        let shown = format_text(interp, id)?;
        return Err(value_error(format!(
            "{what} ID cannot be negative, got {shown}"
        )));
    }
    Ok(id.clone())
}

/// The `group=` / `extra_groups=` / `user=` checks of `Popen.__init__`
/// (always empty on Windows, where `os` has no `setregid`).
#[cfg_attr(windows, allow(dead_code))]
struct Ids {
    gid: Option<Value>,
    gids: Option<Vec<Value>>,
    uid: Option<Value>,
}

fn resolve_ids(
    interp: &mut Interpreter,
    group: &Value,
    extra_groups: &Value,
    user: &Value,
) -> Result<Ids> {
    let mut gid = None;
    if !group.is_none() {
        if !os_has(interp, "setregid")? {
            return Err(value_error(
                "The 'group' parameter is not supported on the current platform",
            ));
        }
        let id = if is_str(group) {
            lookup_id(
                interp,
                "grp",
                "getgrnam",
                "gr_gid",
                group,
                "The group parameter cannot be a string on systems without the grp module",
            )?
        } else if is_int(group) {
            group.clone()
        } else {
            let shown = class_repr(interp, group)?;
            return Err(type_error(format!(
                "Group must be a string or an integer, not {shown}"
            )));
        };
        gid = Some(checked_id(interp, &id, "Group")?);
    }

    let mut gids = None;
    if !extra_groups.is_none() {
        if !os_has(interp, "setgroups")? {
            return Err(value_error(
                "The 'extra_groups' parameter is not supported on the current platform",
            ));
        } else if is_str(extra_groups) {
            return Err(value_error("Groups must be a list, not a string"));
        }
        let mut list = Vec::new();
        let iter = crate::interpreter::make_iterator(interp, extra_groups)?;
        while let Some(item) = next_item(interp, &iter)? {
            if is_str(&item) {
                list.push(lookup_id(
                    interp,
                    "grp",
                    "getgrnam",
                    "gr_gid",
                    &item,
                    "Items in extra_groups cannot be strings on systems without the grp module",
                )?);
            } else if is_int(&item) {
                list.push(item);
            } else {
                let shown = class_repr(interp, &item)?;
                return Err(type_error(format!(
                    "Items in extra_groups must be a string or integer, not {shown}"
                )));
            }
        }
        for id in &list {
            checked_id(interp, id, "Group")?;
        }
        gids = Some(list);
    }

    let mut uid = None;
    if !user.is_none() {
        if !os_has(interp, "setreuid")? {
            return Err(value_error(
                "The 'user' parameter is not supported on the current platform",
            ));
        }
        let id = if is_str(user) {
            lookup_id(
                interp,
                "pwd",
                "getpwnam",
                "pw_uid",
                user,
                "The user parameter cannot be a string on systems without the pwd module",
            )?
        } else if is_int(user) {
            user.clone()
        } else {
            return Err(type_error("User must be a string or an integer"));
        };
        uid = Some(checked_id(interp, &id, "User")?);
    }
    Ok(Ids { gid, gids, uid })
}

/// `next(it)`, `None` at exhaustion.
pub(super) fn next_item(interp: &mut Interpreter, iter: &Value) -> Result<Option<Value>> {
    let saved = (pyrust_core::captured_error_frames_len() > 0)
        .then(pyrust_core::clone_captured_error_frames);
    match interp.call_next(iter, None) {
        Ok(value) => Ok(Some(value)),
        Err(err) if crate::interpreter::is_stop_iteration_error(&err) => {
            pyrust_core::reset_captured_error_frames();
            for frame in saved.into_iter().flatten().rev() {
                pyrust_core::record_traceback_frame(frame);
            }
            Ok(None)
        }
        Err(err) => Err(err),
    }
}

/// `list(iterable)`.
fn to_list(interp: &mut Interpreter, iterable: &Value) -> Result<Vec<Value>> {
    if let ValueKind::List(items) = iterable.kind() {
        return Ok(items.to_vec());
    }
    if let ValueKind::Tuple(items) = iterable.kind() {
        return Ok(items.to_vec());
    }
    let iter = crate::interpreter::make_iterator(interp, iterable)?;
    let mut out = Vec::new();
    while let Some(item) = next_item(interp, &iter)? {
        out.push(item);
    }
    Ok(out)
}

/// `isinstance(value, os.PathLike)`: its type defines `__fspath__`.
fn is_path_like(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    if matches!(
        value.kind(),
        ValueKind::Str(_) | ValueKind::Bytes(_) | ValueKind::List(_) | ValueKind::Tuple(_)
    ) {
        return Ok(false);
    }
    let cls = crate::interpreter::value_class(value);
    crate::builtin_modules::bz2::support::hasattr(interp, &cls, "__fspath__")
}

/// The `(key, value)` pairs of `env.items()`.
#[cfg(unix)]
fn env_items(interp: &mut Interpreter, env: &Value) -> Result<Vec<(Value, Value)>> {
    if let ValueKind::Dict(dict) = env.kind() {
        return Ok(dict
            .iter()
            .map(|(k, v)| (crate::interpreter::key_ref_to_value(k), v.clone()))
            .collect());
    }
    let items = method(interp, env, "items", &[])?;
    let iter = crate::interpreter::make_iterator(interp, &items)?;
    let mut out = Vec::new();
    while let Some(item) = next_item(interp, &iter)? {
        let pair = to_list(interp, &item)?;
        if pair.len() != 2 {
            return Err(value_error(format!(
                "{} values to unpack (expected 2{})",
                if pair.len() < 2 {
                    "not enough"
                } else {
                    "too many"
                },
                if pair.len() < 2 {
                    format!(", got {}", pair.len())
                } else {
                    String::new()
                }
            )));
        }
        let mut pair = pair.into_iter();
        let key = pair.next().unwrap_or_else(Value::none);
        let value = pair.next().unwrap_or_else(Value::none);
        out.push((key, value));
    }
    Ok(out)
}

/// `bytes` as an `OsString`.
#[cfg(unix)]
fn os_string(bytes: Vec<u8>) -> OsString {
    use std::os::unix::ffi::OsStringExt;
    OsString::from_vec(bytes)
}

/// `os.fsencode(value)` checked for an embedded NUL (`_fork_exec`).
#[cfg(unix)]
fn fs_arg(interp: &mut Interpreter, value: &Value) -> Result<OsString> {
    let bytes = super::support::fsencode(interp, value)?;
    if bytes.contains(&0) {
        return Err(value_error("embedded null byte"));
    }
    Ok(os_string(bytes))
}

/// The POSIX `_execute_child`: the argument list, `executable`, the
/// environment and the `fork_exec` options.
#[cfg(unix)]
#[allow(clippy::too_many_arguments)]
fn posix_spec(
    interp: &mut Interpreter,
    cmd_args: &Value,
    executable: &Value,
    shell: bool,
    cwd: &Value,
    env: &Value,
    pass_fds: &Value,
    start_new_session: bool,
    process_group: i64,
    umask: i64,
    ids: Ids,
    stdio: [StdioSpec; 3],
) -> Result<SpawnSpec> {
    let mut list = if is_str(cmd_args) || matches!(cmd_args.kind(), ValueKind::Bytes(_)) {
        vec![cmd_args.clone()]
    } else if is_path_like(interp, cmd_args)? {
        if shell {
            return Err(type_error(
                "path-like args is not allowed when shell is true",
            ));
        }
        vec![cmd_args.clone()]
    } else {
        to_list(interp, cmd_args)?
    };
    if shell {
        let mut full = vec![Value::string("/bin/sh"), Value::string("-c")];
        full.append(&mut list);
        list = full;
        if truthy(interp, executable)? {
            list[0] = executable.clone();
        }
    }
    let executable = if executable.is_none() {
        list.first()
            .cloned()
            .ok_or_else(|| PyError::named("IndexError", "list index out of range"))?
    } else {
        executable.clone()
    };
    audit(interp, &executable, &Value::list(list.clone()), cwd, env)?;

    let env = if env.is_none() {
        None
    } else {
        let mut pairs = Vec::new();
        for (key, value) in env_items(interp, env)? {
            let key = super::support::fsencode(interp, &key)?;
            if key.contains(&b'=') {
                return Err(value_error("illegal environment variable name"));
            }
            let value = super::support::fsencode(interp, &value)?;
            pairs.push((key, value));
        }
        let mut out = Vec::with_capacity(pairs.len());
        for (key, value) in pairs {
            if key.contains(&0) || value.contains(&0) {
                return Err(value_error("embedded null byte"));
            }
            out.push((os_string(key), os_string(value)));
        }
        Some(out)
    };
    let error_filename = match str_text(&executable) {
        Some(text) => text,
        None => match executable.kind() {
            ValueKind::Bytes(bytes) => String::from_utf8_lossy(bytes.as_slice()).into_owned(),
            _ => String::new(),
        },
    };
    let program = fs_arg(interp, &executable)?;
    let mut argv = Vec::with_capacity(list.len());
    for item in &list {
        argv.push(fs_arg(interp, item)?);
    }
    let cwd = if cwd.is_none() {
        None
    } else {
        Some(fs_arg(interp, cwd)?)
    };

    let mut fds = Vec::new();
    for fd in to_list(interp, pass_fds)? {
        let int = builtin(interp, "int")?;
        let fd = call(interp, int, &[fd])?;
        let fd = int_i64(&fd)
            .and_then(|fd| i32::try_from(fd).ok())
            .ok_or_else(|| PyError::named("OverflowError", "fd is greater than maximum"))?;
        if !fds.contains(&fd) {
            fds.push(fd);
        }
    }
    fds.sort_unstable();
    let to_u32 = |v: &Value| -> Result<u32> {
        int_i64(v)
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| PyError::named("OverflowError", "uid/gid is greater than maximum"))
    };
    let gid = ids.gid.as_ref().map(to_u32).transpose()?;
    let uid = ids.uid.as_ref().map(to_u32).transpose()?;
    let gids = match &ids.gids {
        Some(list) => Some(list.iter().map(to_u32).collect::<Result<Vec<_>>>()?),
        None => None,
    };

    let mut argv = argv.into_iter();
    let arg0 = argv.next();
    let [stdin, stdout, stderr] = stdio;
    Ok(SpawnSpec {
        arg0: if arg0.as_ref() == Some(&program) {
            None
        } else {
            arg0
        },
        program,
        args: argv.collect(),
        posix: process::PosixOptions {
            pass_fds: fds,
            start_new_session,
            process_group: libc::pid_t::try_from(process_group).unwrap_or(-1),
            gid,
            gids,
            uid,
            umask: i32::try_from(umask).unwrap_or(-1),
        },
        cwd,
        env,
        stdin,
        stdout,
        stderr,
        error_filename,
    })
}

/// The `executable` and the command line after it, as `CreateProcess`
/// parses a command line without an application name: the first
/// whitespace-delimited (or quoted) token is the program.
#[cfg(any(windows, test))]
pub(super) fn split_windows_cmdline(cmdline: &str) -> (String, Option<String>) {
    let s = cmdline.trim_start_matches([' ', '\t']);
    if s.is_empty() {
        return (String::new(), None);
    }
    let (prog, rest) = if let Some(quoted) = s.strip_prefix('"') {
        match quoted.find('"') {
            Some(end) => (&quoted[..end], &quoted[end + 1..]),
            None => (quoted, ""),
        }
    } else {
        let end = s.find([' ', '\t']).unwrap_or(s.len());
        (&s[..end], &s[end..])
    };
    let tail = rest.trim_start_matches([' ', '\t']);
    (
        prog.to_string(),
        (!tail.is_empty()).then(|| tail.to_string()),
    )
}

/// `os.environ.get(name)`.
#[cfg(windows)]
fn environ_get(interp: &mut Interpreter, name: &str, default: Value) -> Result<Value> {
    let os = imported(interp, "os")?;
    let environ = attr(interp, &os, "environ")?;
    method(interp, &environ, "get", &[Value::string(name), default])
}

/// The Windows `_execute_child`: `list2cmdline`, the `shell` command line,
/// `getenvironment()` and `creationflags`.
#[cfg(windows)]
#[allow(clippy::too_many_arguments)]
fn windows_spec(
    interp: &mut Interpreter,
    cmd_args: &Value,
    executable: &Value,
    shell: bool,
    cwd: &Value,
    env: &Value,
    creationflags: u32,
    stdio: [StdioSpec; 3],
) -> Result<SpawnSpec> {
    let list2cmdline = global("list2cmdline")?;
    let cmdline = if is_str(cmd_args) {
        super::support::text(cmd_args)
    } else if matches!(cmd_args.kind(), ValueKind::Bytes(_)) {
        if shell {
            return Err(type_error("bytes args is not allowed on Windows"));
        }
        let line = call(interp, list2cmdline, &[Value::list(vec![cmd_args.clone()])])?;
        super::support::text(&line)
    } else if is_path_like(interp, cmd_args)? {
        if shell {
            return Err(type_error(
                "path-like args is not allowed when shell is true",
            ));
        }
        let line = call(interp, list2cmdline, &[Value::list(vec![cmd_args.clone()])])?;
        super::support::text(&line)
    } else {
        let line = call(interp, list2cmdline, std::slice::from_ref(cmd_args))?;
        super::support::text(&line)
    };

    let mut executable = if executable.is_none() {
        None
    } else {
        Some(super::support::text(&super::support::fsdecode(
            interp, executable,
        )?))
    };

    let (cmdline, shell_tail) = if shell {
        let comspec = match executable.as_deref() {
            Some(exe) if !exe.is_empty() => exe.to_string(),
            _ => {
                let mut comspec = environ_get(interp, "ComSpec", Value::none())?;
                if !truthy(interp, &comspec)? {
                    let root = environ_get(interp, "SystemRoot", Value::string(""))?;
                    let os = imported(interp, "os")?;
                    let path = attr(interp, &os, "path")?;
                    comspec = method(
                        interp,
                        &path,
                        "join",
                        &[root, Value::string("System32"), Value::string("cmd.exe")],
                    )?;
                    let isabs = method(interp, &path, "isabs", std::slice::from_ref(&comspec))?;
                    if !truthy(interp, &isabs)? {
                        return Err(PyError::named(
                            "FileNotFoundError",
                            "shell not found: neither %ComSpec% nor %SystemRoot% is set",
                        ));
                    }
                }
                let os = imported(interp, "os")?;
                let path = attr(interp, &os, "path")?;
                let isabs = method(interp, &path, "isabs", std::slice::from_ref(&comspec))?;
                let comspec = format_text(interp, &comspec)?;
                if truthy(interp, &isabs)? {
                    executable = Some(comspec.clone());
                }
                comspec
            }
        };
        let tail = format!("/c \"{cmdline}\"");
        (format!("{comspec} {tail}"), Some(tail))
    } else {
        (cmdline, None)
    };

    let cwd = if cwd.is_none() {
        None
    } else {
        Some(super::support::text(&super::support::fsdecode(
            interp, cwd,
        )?))
    };
    let exe_value = executable
        .as_deref()
        .map_or_else(Value::none, Value::string);
    let cwd_value = cwd.as_deref().map_or_else(Value::none, Value::string);
    audit(
        interp,
        &exe_value,
        &Value::string(&cmdline),
        &cwd_value,
        env,
    )?;

    let env = if env.is_none() {
        None
    } else {
        Some(windows_environment(interp, env)?)
    };

    let (program, raw_tail) = match executable {
        Some(exe) => {
            let tail = match shell_tail {
                Some(tail) => Some(tail),
                None => split_windows_cmdline(&cmdline).1,
            };
            (exe, tail)
        }
        None => {
            let (prog, tail) = split_windows_cmdline(&cmdline);
            if prog.is_empty() {
                return Err(super::support::os_error(
                    "OSError",
                    22,
                    "The parameter is incorrect",
                    None,
                ));
            }
            (prog, tail)
        }
    };
    if program.contains('\0')
        || raw_tail.as_deref().is_some_and(|t| t.contains('\0'))
        || cwd.as_deref().is_some_and(|c| c.contains('\0'))
    {
        return Err(value_error("embedded null character"));
    }
    let [stdin, stdout, stderr] = stdio;
    Ok(SpawnSpec {
        program: OsString::from(program),
        raw_tail,
        creationflags,
        cwd: cwd.map(OsString::from),
        env,
        stdin,
        stdout,
        stderr,
    })
}

/// `_winapi`'s `getenvironment(env)`: string keys and values, no NUL, and
/// no `=` after the first character (`=C:` style hidden variables pass).
#[cfg(windows)]
fn windows_environment(interp: &mut Interpreter, env: &Value) -> Result<Vec<(OsString, OsString)>> {
    let (keys, values) = if let ValueKind::Dict(dict) = env.kind() {
        let keys: Vec<Value> = dict
            .iter()
            .map(|(k, _)| crate::interpreter::key_ref_to_value(k))
            .collect();
        let values: Vec<Value> = dict.iter().map(|(_, v)| v.clone()).collect();
        (keys, values)
    } else {
        let cls = crate::interpreter::value_class(env);
        if !crate::builtin_modules::bz2::support::hasattr(interp, &cls, "__getitem__")? {
            return Err(type_error("environment must be dictionary or None"));
        }
        let keys = method(interp, env, "keys", &[])?;
        let keys = to_list(interp, &keys)?;
        let values = method(interp, env, "values", &[])?;
        let values = to_list(interp, &values)?;
        (keys, values)
    };
    if keys.len() != values.len() {
        return Err(PyError::named(
            "RuntimeError",
            "environment changed size during iteration",
        ));
    }
    let mut out = Vec::with_capacity(keys.len());
    for (key, value) in keys.iter().zip(values.iter()) {
        let (Some(key), Some(value)) = (str_text(key), str_text(value)) else {
            return Err(type_error("environment can only contain strings"));
        };
        if key.contains('\0') || value.contains('\0') {
            return Err(value_error("embedded null character"));
        }
        if key.get(1..).is_some_and(|rest| rest.contains('=')) {
            return Err(value_error("illegal environment variable name"));
        }
        out.push((OsString::from(key), OsString::from(value)));
    }
    Ok(out)
}

/// `sys.audit("subprocess.Popen", executable, args, cwd, env)`.
fn audit(
    interp: &mut Interpreter,
    executable: &Value,
    cmd_args: &Value,
    cwd: &Value,
    env: &Value,
) -> Result<()> {
    let sys = imported(interp, "sys")?;
    if let Some(hook) = crate::builtin_modules::bz2::support::getattr_opt(interp, &sys, "audit")? {
        call(
            interp,
            hook,
            &[
                Value::string("subprocess.Popen"),
                executable.clone(),
                cmd_args.clone(),
                cwd.clone(),
                env.clone(),
            ],
        )?;
    }
    Ok(())
}

/// `Popen.__init__`.
pub(super) fn init(interp: &mut Interpreter, call_args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&args::POPEN_INIT, call_args)?;
    let this = b.or_none(0);
    let cmd_args = b.or_none(1);
    let mut bufsize = b.or(2, || Value::int(-1));
    let executable = b.or_none(3);
    let stdin = b.or_none(4);
    let stdout = b.or_none(5);
    let stderr = b.or_none(6);
    let preexec_fn = b.or_none(7);
    let close_fds = b.or(8, || Value::bool_(true));
    let shell = b.or(9, || Value::bool_(false));
    let cwd = b.or_none(10);
    let env = b.or_none(11);
    let universal_newlines = b.or_none(12);
    let startupinfo = b.or_none(13);
    let creationflags = b.or(14, || Value::int(0));
    let _restore_signals = b.or(15, || Value::bool_(true));
    let start_new_session = b.or(16, || Value::bool_(false));
    let pass_fds = b.or(17, || Value::tuple(Vec::new()));
    let user = b.or_none(18);
    let group = b.or_none(19);
    let extra_groups = b.or_none(20);
    let encoding = b.or_none(21);
    let errors = b.or_none(22);
    let text_arg = b.or_none(23);
    let umask = b.or(24, || Value::int(-1));
    let mut pipesize = b.or(25, || Value::int(-1));
    let process_group = b.or_none(26);

    let cleanup = global("_cleanup")?;
    call(interp, cleanup, &[])?;
    set_attr(interp, &this, "_input", Value::none())?;
    set_attr(interp, &this, "_communication_started", Value::bool_(false))?;
    if bufsize.is_none() {
        bufsize = Value::int(-1);
    }
    if !is_int(&bufsize) {
        return Err(type_error("bufsize must be an integer"));
    }
    if pipesize.is_none() {
        pipesize = Value::int(-1);
    }
    if !is_int(&pipesize) {
        return Err(type_error("pipesize must be an integer"));
    }

    #[cfg(windows)]
    {
        let _ = &close_fds;
        if !preexec_fn.is_none() {
            return Err(value_error(
                "preexec_fn is not supported on Windows platforms",
            ));
        }
    }
    #[cfg(unix)]
    {
        // `preexec_fn` cannot run: the child is started without forking
        // the interpreter.
        let _ = &preexec_fn;
        if truthy(interp, &pass_fds)? && !truthy(interp, &close_fds)? {
            let warnings = imported(interp, "warnings")?;
            let category = builtin(interp, "RuntimeWarning")?;
            method(
                interp,
                &warnings,
                "warn",
                &[Value::string("pass_fds overriding close_fds."), category],
            )?;
        }
        if !startupinfo.is_none() {
            return Err(value_error(
                "startupinfo is only supported on Windows platforms",
            ));
        }
        if !py_eq(interp, &creationflags, &Value::int(0))? {
            return Err(value_error(
                "creationflags is only supported on Windows platforms",
            ));
        }
    }
    #[cfg(windows)]
    let _ = &startupinfo;

    set_attr(interp, &this, "args", cmd_args.clone())?;
    for name in ["stdin", "stdout", "stderr", "pid", "returncode"] {
        set_attr(interp, &this, name, Value::none())?;
    }
    set_attr(interp, &this, "encoding", encoding.clone())?;
    set_attr(interp, &this, "errors", errors.clone())?;
    set_attr(interp, &this, "pipesize", pipesize.clone())?;

    if !text_arg.is_none()
        && !universal_newlines.is_none()
        && truthy(interp, &universal_newlines)? != truthy(interp, &text_arg)?
    {
        return Err(raise_global(
            interp,
            "SubprocessError",
            vec![Value::string(
                "Cannot disambiguate when both text and universal_newlines are supplied but \
                 different. Pass one or the other.",
            )],
            Vec::new(),
        ));
    }

    let text_mode = py_or(
        interp,
        vec![
            encoding.clone(),
            errors.clone(),
            text_arg.clone(),
            universal_newlines.clone(),
        ],
    )?;
    set_attr(interp, &this, "text_mode", text_mode.clone())?;
    let text_mode = truthy(interp, &text_mode)?;
    let mut encoding = encoding;
    if text_mode && encoding.is_none() {
        let text_encoding = global("_text_encoding")?;
        encoding = call(interp, text_encoding, &[])?;
        set_attr(interp, &this, "encoding", encoding.clone())?;
    }
    set_attr(interp, &this, "_sigint_wait_secs", Value::float(0.25))?;
    set_attr(interp, &this, "_closed_child_pipe_fds", Value::bool_(false))?;

    let process_group = if process_group.is_none() {
        Value::int(-1)
    } else {
        process_group
    };
    let ids = resolve_ids(interp, &group, &extra_groups, &user)?;

    let stdio = [
        stdio_spec(interp, &stdin, Role::Stdin)?,
        stdio_spec(interp, &stdout, Role::Stdout)?,
        stdio_spec(interp, &stderr, Role::Stderr)?,
    ];
    let any_pipe = stdio.iter().any(|s| matches!(s, StdioSpec::Pipe));
    let codec = pipe_codec(text_mode && any_pipe, &encoding, &errors)?;
    let shell = truthy(interp, &shell)?;

    #[cfg(unix)]
    let spec = {
        let _ = ids.gids.as_ref();
        let process_group = int_i64(&process_group).ok_or_else(|| {
            type_error(format!(
                "'{}' object cannot be interpreted as an integer",
                type_name(&process_group)
            ))
        })?;
        let umask = int_i64(&umask).ok_or_else(|| {
            type_error(format!(
                "'{}' object cannot be interpreted as an integer",
                type_name(&umask)
            ))
        })?;
        let start_new_session = truthy(interp, &start_new_session)?;
        posix_spec(
            interp,
            &cmd_args,
            &executable,
            shell,
            &cwd,
            &env,
            &pass_fds,
            start_new_session,
            process_group,
            umask,
            ids,
            stdio,
        )?
    };
    #[cfg(windows)]
    let spec = {
        let _ = (&ids, &umask, &process_group, &start_new_session, &pass_fds);
        let flags = int_i64(&creationflags).ok_or_else(|| {
            type_error(format!(
                "'{}' object cannot be interpreted as an integer",
                type_name(&creationflags)
            ))
        })?;
        let flags = u32::try_from(flags).map_err(|_| {
            PyError::named(
                "OverflowError",
                "Python int too large to convert to C unsigned long",
            )
        })?;
        windows_spec(
            interp,
            &cmd_args,
            &executable,
            shell,
            &cwd,
            &env,
            flags,
            stdio,
        )?
    };

    let mut prepared = process::prepare(spec)?;
    let started = interp.release_gil_during(|| process::spawn(&mut prepared));
    let child = started.map_err(|err| process::spawn_error(&prepared, &err))?;
    let spawned = process::finish(prepared, child);

    set_attr(interp, &this, "_closed_child_pipe_fds", Value::bool_(true))?;
    set_attr(interp, &this, "_child_created", Value::bool_(true))?;
    let pid = spawned.proc.pid();
    set_attr(interp, &this, "pid", Value::int(i64::from(pid)))?;
    native_state::set_native_state(
        &this,
        PopenState {
            proc: Arc::new(spawned.proc),
            feed: None,
        },
    )?;
    if let Some(handle) = spawned.stdin {
        set_attr(interp, &this, "stdin", pipes::new_writer(handle, &codec))?;
    }
    if let Some(handle) = spawned.stdout {
        set_attr(interp, &this, "stdout", pipes::new_reader(handle, &codec))?;
    }
    if let Some(handle) = spawned.stderr {
        set_attr(interp, &this, "stderr", pipes::new_reader(handle, &codec))?;
    }
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// Small methods
// ---------------------------------------------------------------------------

/// `Popen.__repr__`.
pub(super) fn repr(interp: &mut Interpreter, call_args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&args::POPEN_REPR, call_args)?;
    let this = b.or_none(0);
    let cls = attr(interp, &this, "__class__")?;
    let name = attr(interp, &cls, "__name__")?;
    let name = format_text(interp, &name)?;
    let rc = attr(interp, &this, "returncode")?;
    let rc = format_text(interp, &rc)?;
    let cmd = attr(interp, &this, "args")?;
    let cmd = repr_of(interp, &cmd)?;
    let obj_repr = format!("<{name}: returncode: {rc} args: {cmd}>");
    if obj_repr.chars().count() > 80 {
        let head: String = obj_repr.chars().take(76).collect();
        return Ok(Value::string(format!("{head}...>")));
    }
    Ok(Value::string(obj_repr))
}

/// `Popen.universal_newlines` (getter): `self.text_mode`.
pub(super) fn universal_newlines(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    attr(interp, this, "text_mode")
}

/// `Popen.universal_newlines = value`: `self.text_mode = bool(value)`.
pub(super) fn set_universal_newlines(
    interp: &mut Interpreter,
    this: &Value,
    value: &Value,
) -> Result<Value> {
    let flag = truthy(interp, value)?;
    set_attr(interp, this, "text_mode", Value::bool_(flag))?;
    Ok(Value::none())
}

/// `Popen._translate_newlines(data, encoding, errors)`.
pub(super) fn translate_newlines(
    interp: &mut Interpreter,
    call_args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&args::POPEN_TRANSLATE_NEWLINES, call_args)?;
    let data = b.or_none(1);
    let encoding = b.or_none(2);
    let errors = b.or_none(3);
    let decoded = method(interp, &data, "decode", &[encoding, errors])?;
    translate_text(interp, &decoded)
}

/// `text.replace("\r\n", "\n").replace("\r", "\n")`.
fn translate_text(interp: &mut Interpreter, decoded: &Value) -> Result<Value> {
    match decoded.as_str() {
        Some(text) if !text.contains('\r') => Ok(decoded.clone()),
        Some(text) => Ok(Value::string(pipes::translate_newlines(text))),
        None => {
            let once = method(
                interp,
                decoded,
                "replace",
                &[Value::string("\r\n"), Value::string("\n")],
            )?;
            method(
                interp,
                &once,
                "replace",
                &[Value::string("\r"), Value::string("\n")],
            )
        }
    }
}

/// `Popen.__enter__`.
pub(super) fn enter(_interp: &mut Interpreter, call_args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&args::POPEN_ENTER, call_args)?;
    Ok(b.or_none(0))
}

/// `if stream: stream.close()`.
fn close_if_set(interp: &mut Interpreter, this: &Value, name: &str) -> Result<()> {
    let stream = attr(interp, this, name)?;
    if truthy(interp, &stream)? {
        method(interp, &stream, "close", &[])?;
    }
    Ok(())
}

/// `try: self._wait(timeout=t) except TimeoutExpired: pass`.
fn wait_ignoring_timeout(interp: &mut Interpreter, this: &Value, timeout: Value) -> Result<()> {
    match catch(interp, |interp| {
        method_kw(interp, this, "_wait", &[], &[("timeout", timeout)])
    })? {
        Ok(_) => Ok(()),
        Err(caught) => {
            let timeout_expired = global("TimeoutExpired")?;
            if isinstance(interp, &caught.exc, &timeout_expired)? {
                caught.handled();
                Ok(())
            } else {
                Err(caught.reraise())
            }
        }
    }
}

/// `Popen.__exit__`.
pub(super) fn exit(interp: &mut Interpreter, call_args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&args::POPEN_EXIT, call_args)?;
    let this = b.or_none(0);
    let exc_type = b.or_none(1);
    close_if_set(interp, &this, "stdout")?;
    close_if_set(interp, &this, "stderr")?;
    // try: <close stdin> finally: ...
    let closed = close_if_set(interp, &this, "stdin");
    let keyboard_interrupt = builtin(interp, "KeyboardInterrupt")?;
    if py_eq(interp, &exc_type, &keyboard_interrupt)? {
        let secs = attr(interp, &this, "_sigint_wait_secs")?;
        if compare(interp, &secs, BinaryOp::Gt, &Value::int(0))? {
            wait_ignoring_timeout(interp, &this, secs)?;
        }
        set_attr(interp, &this, "_sigint_wait_secs", Value::int(0))?;
        // `return` in `finally` discards an error from closing stdin.
        return Ok(Value::none());
    }
    method(interp, &this, "wait", &[])?;
    closed?;
    Ok(Value::none())
}

/// `Popen.__del__(self, _maxsize=sys.maxsize, _warn=warnings.warn)`.
pub(super) fn del(interp: &mut Interpreter, call_args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&args::POPEN_DEL, call_args)?;
    let this = b.or_none(0);
    let maxsize = b.or(1, || Value::int(i64::MAX));
    let warn = b.take(2);
    let created = attr(interp, &this, "_child_created")?;
    if !truthy(interp, &created)? {
        return Ok(Value::none());
    }
    if attr(interp, &this, "returncode")?.is_none() {
        let warn = match warn {
            Some(warn) => warn,
            None => {
                let warnings = imported(interp, "warnings")?;
                attr(interp, &warnings, "warn")?
            }
        };
        let pid = attr(interp, &this, "pid")?;
        let message = percent(interp, "subprocess %s is still running", vec![pid])?;
        let category = builtin(interp, "ResourceWarning")?;
        super::support::call_kw(
            interp,
            warn,
            &[message, category],
            &[("source", this.clone())],
        )?;
    }
    method_kw(
        interp,
        &this,
        "_internal_poll",
        &[],
        &[("_deadstate", maxsize)],
    )?;
    let active = global("_active")?;
    if attr(interp, &this, "returncode")?.is_none() && !active.is_none() {
        method(interp, &active, "append", &[this])?;
    }
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// stdin / stdout helpers
// ---------------------------------------------------------------------------

/// Whether an `OSError` from a pipe write is one `communicate()` ignores:
/// `BrokenPipeError`, or `EINVAL` (Windows reports a pipe whose reader is
/// gone that way).
fn ignorable_pipe_error(err: &std::io::Error) -> bool {
    err.kind() == std::io::ErrorKind::BrokenPipe || matches!(err.raw_os_error(), Some(22 | 232))
}

/// `_stdin_write` on a native pipe: the write and close run with the GIL
/// released.
fn native_stdin_write(
    interp: &mut Interpreter,
    state: &BuiltinState,
    input: &Value,
    has_input: bool,
) -> Result<()> {
    let data = pipes::with_writer(state, |w| {
        if !has_input {
            return Ok(None);
        }
        if w.is_closed() {
            return Err(pipes::closed_error(pipes::closed_op_message(
                w.is_binary(),
                "write to closed file",
            )));
        }
        let (encoding, errors) = w.codec();
        let (data, _) = pipes::writer_payload(w.is_binary(), &encoding, &errors, input)?;
        Ok(Some(data))
    })?;
    let Some(mut handle) = pipes::with_writer(state, |w| Ok(w.take_handle()))? else {
        return Ok(());
    };
    let written = interp.release_gil_during(move || -> std::io::Result<()> {
        if let Some(data) = data
            && !data.is_empty()
            && let Err(err) = handle.write_all(&data)
            && !ignorable_pipe_error(&err)
        {
            return Err(err);
        }
        match handle.flush() {
            Err(err) if !ignorable_pipe_error(&err) => Err(err),
            _ => Ok(()),
        }
    });
    written.map_err(|err| pipes::io_error_to_py(&err))
}

/// `try: f() except BrokenPipeError: pass except OSError as exc: if exc.errno
/// != errno.EINVAL: raise`.
fn ignoring_pipe_errors(
    interp: &mut Interpreter,
    f: impl FnOnce(&mut Interpreter) -> Result<Value>,
) -> Result<()> {
    match catch(interp, f)? {
        Ok(_) => Ok(()),
        Err(caught) => {
            if caught.is("BrokenPipeError") {
                caught.handled();
                return Ok(());
            }
            if caught.is("OSError") {
                let errno = attr(interp, &caught.exc, "errno")?;
                if small_int(&errno) == Some(22) {
                    caught.handled();
                    return Ok(());
                }
            }
            Err(caught.reraise())
        }
    }
}

/// `Popen._stdin_write(input)`.
pub(super) fn stdin_write(
    interp: &mut Interpreter,
    call_args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&args::POPEN_STDIN_WRITE, call_args)?;
    let this = b.or_none(0);
    let input = b.or_none(1);
    let has_input = truthy(interp, &input)?;
    let stdin = attr(interp, &this, "stdin")?;
    if let Some(state) = pipes::writer_state(&stdin) {
        native_stdin_write(interp, &state, &input, has_input)?;
        return Ok(Value::none());
    }
    if has_input {
        let data = input.clone();
        let target = stdin.clone();
        ignoring_pipe_errors(interp, move |interp| {
            method(interp, &target, "write", &[data])
        })?;
    }
    ignoring_pipe_errors(interp, move |interp| method(interp, &stdin, "close", &[]))?;
    Ok(Value::none())
}

/// `stream.read()`: on a native pipe the blocking read runs with the GIL
/// released.
fn read_all(interp: &mut Interpreter, stream: &Value) -> Result<Value> {
    let Some(state) = pipes::reader_state(stream) else {
        return method(interp, stream, "read", &[]);
    };
    let handle = pipes::with_reader(&state, |r| {
        if r.is_closed() {
            return Err(pipes::closed_error(pipes::closed_op_message(
                r.is_binary(),
                "read of closed file",
            )));
        }
        Ok(r.take_handle())
    })?;
    if let Some(mut handle) = handle {
        let (data, result) = interp.release_gil_during(move || {
            let mut data = Vec::new();
            let result = handle.read_to_end(&mut data);
            (data, result)
        });
        if let Err(err) = result {
            return Err(pipes::io_error_to_py(&err));
        }
        pipes::with_reader(&state, |r| {
            r.finish_read(data);
            Ok(())
        })?;
    }
    pipes::with_reader(&state, |r| r.read_all_value())
}

// ---------------------------------------------------------------------------
// communicate
// ---------------------------------------------------------------------------

/// The `except KeyboardInterrupt:` wait of `wait()` / `communicate()`:
/// `self._wait(timeout=min(self._sigint_wait_secs, remaining))`, once.
fn sigint_wait(
    interp: &mut Interpreter,
    this: &Value,
    timeout: &Value,
    endtime: &Value,
) -> Result<()> {
    let secs = attr(interp, this, "_sigint_wait_secs")?;
    let sigint_timeout = if timeout.is_none() {
        secs
    } else {
        let remaining = method(
            interp,
            this,
            "_remaining_time",
            std::slice::from_ref(endtime),
        )?;
        let min = builtin(interp, "min")?;
        call(interp, min, &[secs, remaining])?
    };
    set_attr(interp, this, "_sigint_wait_secs", Value::int(0))?;
    wait_ignoring_timeout(interp, this, sigint_timeout)
}

/// `Popen.communicate(input=None, timeout=None)`.
pub(super) fn communicate(
    interp: &mut Interpreter,
    call_args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&args::POPEN_COMMUNICATE, call_args)?;
    let this = b.or_none(0);
    let input = b.or_none(1);
    let timeout = b.or_none(2);

    let started_flag = attr(interp, &this, "_communication_started")?;
    let started = truthy(interp, &started_flag)?;
    if started && truthy(interp, &input)? {
        return Err(value_error(
            "Cannot send input after starting communication",
        ));
    }

    let stdin = attr(interp, &this, "stdin")?;
    let stdout = attr(interp, &this, "stdout")?;
    let stderr = attr(interp, &this, "stderr")?;
    let nones = [&stdin, &stdout, &stderr]
        .iter()
        .filter(|v| v.is_none())
        .count();
    if timeout.is_none() && !started && nones >= 2 {
        let mut out = Value::none();
        let mut err = Value::none();
        if truthy(interp, &stdin)? {
            method(interp, &this, "_stdin_write", &[input])?;
        } else if truthy(interp, &stdout)? {
            out = read_all(interp, &stdout)?;
            method(interp, &stdout, "close", &[])?;
        } else if truthy(interp, &stderr)? {
            err = read_all(interp, &stderr)?;
            method(interp, &stderr, "close", &[])?;
        }
        method(interp, &this, "wait", &[])?;
        return Ok(Value::tuple(vec![out, err]));
    }

    let endtime = if timeout.is_none() {
        Value::none()
    } else {
        let secs = timeout_seconds(interp, &timeout)?;
        Value::float(monotonic(interp)? + secs)
    };
    let result = catch(interp, |interp| {
        method(
            interp,
            &this,
            "_communicate",
            &[input, endtime.clone(), timeout.clone()],
        )
    });
    let result = match result {
        Ok(Ok(pair)) => Ok(pair),
        Ok(Err(caught)) => {
            if caught.is("KeyboardInterrupt") {
                // https://bugs.python.org/issue25942: give the child (which
                // got the same SIGINT) a moment to exit.
                sigint_wait(interp, &this, &timeout, &endtime)?;
            }
            Err(caught.reraise())
        }
        Err(err) => Err(err),
    };
    // finally: self._communication_started = True
    set_attr(interp, &this, "_communication_started", Value::bool_(true))?;
    let pair = result?;
    let remaining = method(interp, &this, "_remaining_time", &[endtime])?;
    method_kw(interp, &this, "wait", &[], &[("timeout", remaining)])?;
    Ok(pair)
}

/// One output stream of `_communicate`.
enum Reader {
    /// No pipe (`self.stdout is None`).
    Absent,
    /// A native pipe drained by a background thread.
    Native {
        state: BuiltinState,
        drain: Arc<Drain>,
    },
    /// A native pipe closed before `communicate()`.
    Closed,
    /// Any other file object: read synchronously.
    Python(Value),
}

/// Start (or resume) draining `stream`.
fn start_reader(interp: &mut Interpreter, stream: &Value) -> Result<Reader> {
    if !truthy(interp, stream)? {
        return Ok(Reader::Absent);
    }
    let Some(state) = pipes::reader_state(stream) else {
        return Ok(Reader::Python(stream.clone()));
    };
    let drain = pipes::with_reader(&state, |r| {
        if let Some(drain) = &r.drain {
            return Ok(Some(Arc::clone(drain)));
        }
        if r.is_closed() {
            return Ok(None);
        }
        let (initial, handle) = r.take_for_drain();
        let drain = match handle {
            Some(handle) => Drain::spawn(initial, handle),
            None => Drain::completed(initial),
        };
        r.drain = Some(Arc::clone(&drain));
        Ok(Some(drain))
    })?;
    Ok(match drain {
        Some(drain) => Reader::Native { state, drain },
        None => Reader::Closed,
    })
}

/// The bytes collected so far (the `TimeoutExpired.output` of POSIX).
#[cfg(unix)]
fn partial_output(reader: &Reader) -> Value {
    match reader {
        Reader::Native { drain, .. } => {
            let data = drain.snapshot();
            if data.is_empty() {
                Value::none()
            } else {
                Value::bytes(data)
            }
        }
        _ => Value::none(),
    }
}

/// The finished output of one stream, closed afterwards.
fn finish_reader(
    interp: &mut Interpreter,
    this: &Value,
    reader: Reader,
    stream: &Value,
    text_mode: bool,
) -> Result<Value> {
    match reader {
        Reader::Absent => Ok(Value::none()),
        Reader::Closed => {
            if cfg!(windows) {
                Ok(Value::none())
            } else if text_mode {
                Ok(Value::string(""))
            } else {
                Ok(Value::bytes(Vec::new()))
            }
        }
        Reader::Python(stream) => {
            let data = method(interp, &stream, "read", &[])?;
            method(interp, &stream, "close", &[])?;
            Ok(data)
        }
        Reader::Native { state, drain } => {
            let raw = drain.snapshot();
            let (prefix, codec) = pipes::with_reader(&state, |r| {
                let prefix = r.take_pending_text();
                let codec = (!r.is_binary()).then(|| r.codec());
                // The drain stays: a later communicate() returns the same
                // output again, as the source's kept buffers do.
                r.close();
                Ok((prefix, codec))
            })?;
            let Some((encoding, errors)) = codec else {
                return Ok(Value::bytes(raw));
            };
            if !text_mode {
                return Ok(Value::bytes(raw));
            }
            let decoded = if cfg!(windows) {
                let text = pipes::decode_bytes_to_string(&raw, &encoding, &errors)?;
                Value::string(pipes::translate_newlines(&text))
            } else {
                let shown_encoding = attr(interp, stream, "encoding")?;
                let shown_errors = attr(interp, stream, "errors")?;
                method(
                    interp,
                    this,
                    "_translate_newlines",
                    &[Value::bytes(raw), shown_encoding, shown_errors],
                )?
            };
            if prefix.is_empty() {
                Ok(decoded)
            } else {
                let rest = str_text(&decoded).unwrap_or_default();
                Ok(Value::string(format!("{prefix}{rest}")))
            }
        }
    }
}

/// The bytes `_communicate` writes to stdin: `input` encoded as the source
/// does on this platform.
fn stdin_payload(
    interp: &mut Interpreter,
    state: &BuiltinState,
    stdin: &Value,
    input: &Value,
) -> Result<Vec<u8>> {
    let (is_binary, encoding, errors) = pipes::with_writer(state, |w| {
        let (encoding, errors) = w.codec();
        Ok((w.is_binary(), encoding, errors))
    })?;
    if cfg!(windows) {
        // `self._stdin_write(input)`: the TextIOWrapper / BufferedWriter
        // write, with `\n` written as `os.linesep`.
        let (data, _) = pipes::writer_payload(is_binary, &encoding, &errors, input)?;
        return Ok(data);
    }
    // `_save_input`: `input.encode(self.stdin.encoding, self.stdin.errors)`
    // in text mode, then `memoryview(self._input)`.
    let data = if is_binary {
        input.clone()
    } else {
        let shown_encoding = attr(interp, stdin, "encoding")?;
        let shown_errors = attr(interp, stdin, "errors")?;
        method(interp, input, "encode", &[shown_encoding, shown_errors])?
    };
    pipes::bytes_like(&data)?.ok_or_else(|| {
        type_error(format!(
            "memoryview: a bytes-like object is required, not '{}'",
            type_name(&data)
        ))
    })
}

/// Start feeding stdin (first `_communicate` call only).
fn start_feed(interp: &mut Interpreter, this: &Value, stdin: &Value, input: &Value) -> Result<()> {
    let Some(state) = pipes::writer_state(stdin) else {
        method(interp, this, "_stdin_write", std::slice::from_ref(input))?;
        return Ok(());
    };
    if let Some(binary) = pipes::with_writer(&state, |w| Ok(w.is_closed().then(|| w.is_binary())))?
    {
        if truthy(interp, input)? {
            return Err(pipes::closed_error(pipes::closed_op_message(
                binary,
                "write to closed file",
            )));
        }
        return Ok(());
    }
    let data = if truthy(interp, input)? {
        stdin_payload(interp, &state, stdin, input)?
    } else {
        Vec::new()
    };
    let Some(handle) = pipes::with_writer(&state, |w| Ok(w.take_handle()))? else {
        return Ok(());
    };
    if data.is_empty() {
        drop(handle);
        return Ok(());
    }
    let feed = Feed::spawn(data, handle);
    native_state::with_native_state_mut::<PopenState, _>(this, STATE_NAME, |s| {
        s.feed = Some(feed);
        Ok(())
    })
}

/// The POSIX `_communicate` flush of stdin: `BrokenPipeError` and the
/// `ValueError` of an already closed stream are ignored.
fn posix_flush(interp: &mut Interpreter, stdin: &Value) -> Result<()> {
    match catch(interp, |interp| method(interp, stdin, "flush", &[]))? {
        Ok(_) => Ok(()),
        Err(caught) => {
            if caught.is("BrokenPipeError") {
                caught.handled();
                return Ok(());
            }
            if caught.is("ValueError") {
                let closed = attr(interp, stdin, "closed")?;
                if truthy(interp, &closed)? {
                    caught.handled();
                    return Ok(());
                }
            }
            Err(caught.reraise())
        }
    }
}

/// `endtime - _time()` as a deadline (`None` for no timeout).
fn deadline_of(interp: &mut Interpreter, endtime: &Value) -> Result<Option<Instant>> {
    if endtime.is_none() {
        return Ok(None);
    }
    let end = timeout_seconds(interp, endtime)?;
    let remaining = end - monotonic(interp)?;
    let now = Instant::now();
    if remaining.is_nan() || remaining <= 0.0 {
        return Ok(Some(now));
    }
    Ok(Duration::try_from_secs_f64(remaining)
        .ok()
        .and_then(|d| now.checked_add(d)))
}

/// `Popen._communicate(input, endtime, orig_timeout)`.
pub(super) fn communicate_impl(
    interp: &mut Interpreter,
    call_args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&args::POPEN_COMMUNICATE_IMPL, call_args)?;
    let this = b.or_none(0);
    let input = b.or_none(1);
    let endtime = b.or_none(2);
    let orig_timeout = b.or_none(3);

    let stdin = attr(interp, &this, "stdin")?;
    let stdout = attr(interp, &this, "stdout")?;
    let stderr = attr(interp, &this, "stderr")?;
    let started_flag = attr(interp, &this, "_communication_started")?;
    let started = truthy(interp, &started_flag)?;

    let out_reader = start_reader(interp, &stdout)?;
    let err_reader = start_reader(interp, &stderr)?;
    if truthy(interp, &stdin)? && !started {
        if cfg!(unix) {
            posix_flush(interp, &stdin)?;
        }
        start_feed(interp, &this, &stdin, &input)?;
    }

    let feed = native_state::with_native_state::<PopenState, _>(&this, STATE_NAME, |s| {
        Ok(s.feed.clone())
    })?;
    let drains: Vec<Arc<Drain>> = [&out_reader, &err_reader]
        .iter()
        .filter_map(|r| match r {
            Reader::Native { drain, .. } => Some(Arc::clone(drain)),
            _ => None,
        })
        .collect();
    let deadline = deadline_of(interp, &endtime)?;
    let finished = interp.release_gil_during(|| {
        if let Some(feed) = &feed
            && !feed.wait_until(deadline)
        {
            return false;
        }
        drains.iter().all(|drain| drain.wait_until(deadline))
    });
    if !finished {
        #[cfg(windows)]
        {
            let cmd = attr(interp, &this, "args")?;
            return Err(raise_global(
                interp,
                "TimeoutExpired",
                vec![cmd, orig_timeout],
                Vec::new(),
            ));
        }
        #[cfg(unix)]
        {
            let output = partial_output(&out_reader);
            let error = partial_output(&err_reader);
            let cmd = attr(interp, &this, "args")?;
            return Err(raise_global(
                interp,
                "TimeoutExpired",
                vec![cmd, orig_timeout],
                vec![
                    ("output".to_string(), output),
                    ("stderr".to_string(), error),
                ],
            ));
        }
    }
    native_state::with_native_state_mut::<PopenState, _>(&this, STATE_NAME, |s| {
        s.feed = None;
        Ok(())
    })?;
    if !drains.iter().all(|d| d.is_done()) {
        return Err(PyError::runtime("subprocess: pipe drain incomplete".into()));
    }

    if cfg!(unix) {
        let remaining = method(interp, &this, "_remaining_time", &[endtime])?;
        method_kw(interp, &this, "wait", &[], &[("timeout", remaining)])?;
    }
    let text_mode_flag = attr(interp, &this, "text_mode")?;
    let text_mode = truthy(interp, &text_mode_flag)?;
    let out = finish_reader(interp, &this, out_reader, &stdout, text_mode)?;
    let err = finish_reader(interp, &this, err_reader, &stderr, text_mode)?;
    Ok(Value::tuple(vec![out, err]))
}

// ---------------------------------------------------------------------------
// poll / wait
// ---------------------------------------------------------------------------

/// `Popen.poll()`: `self._internal_poll()`.
pub(super) fn poll(interp: &mut Interpreter, call_args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&args::POPEN_POLL, call_args)?;
    let this = b.or_none(0);
    method(interp, &this, "_internal_poll", &[])
}

/// `Popen._internal_poll(_deadstate=None)`.
pub(super) fn internal_poll(
    interp: &mut Interpreter,
    call_args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&args::POPEN_INTERNAL_POLL, call_args)?;
    let this = b.or_none(0);
    let deadstate = b.or_none(1);
    if attr(interp, &this, "returncode")?.is_none() {
        let proc = proc_of(&this)?;
        match proc.poll() {
            Poll::Exited(rc) => set_attr(interp, &this, "returncode", Value::int(rc))?,
            Poll::Running => {}
            Poll::Busy => {
                if cfg!(unix) {
                    // Something else is busy calling waitpid.
                    return Ok(Value::none());
                }
            }
            #[cfg(unix)]
            Poll::Failed(err) => {
                if !deadstate.is_none() {
                    set_attr(interp, &this, "returncode", deadstate)?;
                } else if err.raw_os_error() == Some(libc::ECHILD) {
                    set_attr(interp, &this, "returncode", Value::int(0))?;
                }
            }
        }
    }
    #[cfg(windows)]
    let _ = deadstate;
    attr(interp, &this, "returncode")
}

/// `Popen.wait(timeout=None)`.
pub(super) fn wait(interp: &mut Interpreter, call_args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&args::POPEN_WAIT, call_args)?;
    let this = b.or_none(0);
    let timeout = b.or_none(1);
    let endtime = if timeout.is_none() {
        Value::none()
    } else {
        let secs = timeout_seconds(interp, &timeout)?;
        Value::float(monotonic(interp)? + secs)
    };
    match catch(interp, |interp| {
        method_kw(interp, &this, "_wait", &[], &[("timeout", timeout.clone())])
    })? {
        Ok(rc) => Ok(rc),
        Err(caught) => {
            if caught.is("KeyboardInterrupt") {
                sigint_wait(interp, &this, &timeout, &endtime)?;
            }
            Err(caught.reraise())
        }
    }
}

/// `raise TimeoutExpired(self.args, timeout)`.
fn timeout_expired(interp: &mut Interpreter, this: &Value, timeout: Value) -> PyError {
    match attr(interp, this, "args") {
        Ok(cmd) => raise_global(interp, "TimeoutExpired", vec![cmd, timeout], Vec::new()),
        Err(err) => err,
    }
}

/// `Popen._wait(timeout)`.
pub(super) fn wait_impl(interp: &mut Interpreter, call_args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&args::POPEN_WAIT_IMPL, call_args)?;
    let this = b.or_none(0);
    let timeout = b.or_none(1);

    #[cfg(windows)]
    {
        const INFINITE: u32 = 0xFFFF_FFFF;
        let millis = if timeout.is_none() {
            INFINITE
        } else if compare(interp, &timeout, BinaryOp::Le, &Value::int(0))? {
            0
        } else {
            let secs = timeout_seconds(interp, &timeout)?;
            let millis = (secs * 1000.0).trunc();
            if !(0.0..4_294_967_296.0).contains(&millis) {
                return Err(PyError::named(
                    "OverflowError",
                    "Python int too large to convert to C unsigned long",
                ));
            }
            millis as u32
        };
        if attr(interp, &this, "returncode")?.is_none() {
            let proc = proc_of(&this)?;
            let result = interp.release_gil_during(|| proc.wait_millis(millis));
            match result.map_err(|err| process::windows_os_error(&err))? {
                Some(rc) => set_attr(interp, &this, "returncode", Value::int(rc))?,
                None => return Err(timeout_expired(interp, &this, timeout)),
            }
        }
        attr(interp, &this, "returncode")
    }

    #[cfg(unix)]
    {
        let rc = attr(interp, &this, "returncode")?;
        if !rc.is_none() {
            return Ok(rc);
        }
        let secs = if timeout.is_none() {
            None
        } else {
            Some(timeout_seconds(interp, &timeout)?)
        };
        let proc = proc_of(&this)?;
        let result = interp.release_gil_during(|| proc.wait(secs));
        match result.map_err(|err| PyError::from_io_error(&err, None))? {
            Some(rc) => {
                set_attr(interp, &this, "returncode", Value::int(rc))?;
                Ok(Value::int(rc))
            }
            None => Err(timeout_expired(interp, &this, timeout)),
        }
    }
}

/// `Popen._remaining_time(endtime)`.
pub(super) fn remaining_time(
    interp: &mut Interpreter,
    call_args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&args::POPEN_REMAINING_TIME, call_args)?;
    let endtime = b.or_none(1);
    if endtime.is_none() {
        return Ok(Value::none());
    }
    let now = Value::float(monotonic(interp)?);
    interp.eval_binary(endtime, BinaryOp::Sub, now)
}

/// `Popen._check_timeout(endtime, orig_timeout, stdout_seq, stderr_seq,
/// skip_check_and_raise=False)`.
pub(super) fn check_timeout(
    interp: &mut Interpreter,
    call_args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&args::POPEN_CHECK_TIMEOUT, call_args)?;
    let this = b.or_none(0);
    let endtime = b.or_none(1);
    let orig_timeout = b.or_none(2);
    let stdout_seq = b.or_none(3);
    let stderr_seq = b.or_none(4);
    let skip = b.or(5, || Value::bool_(false));
    if endtime.is_none() {
        return Ok(Value::none());
    }
    let expired = if truthy(interp, &skip)? {
        true
    } else {
        let now = Value::float(monotonic(interp)?);
        compare(interp, &now, BinaryOp::Gt, &endtime)?
    };
    if !expired {
        return Ok(Value::none());
    }
    let joined = |interp: &mut Interpreter, seq: &Value| -> Result<Value> {
        if truthy(interp, seq)? {
            method(
                interp,
                &Value::bytes(Vec::new()),
                "join",
                std::slice::from_ref(seq),
            )
        } else {
            Ok(Value::none())
        }
    };
    let output = joined(interp, &stdout_seq)?;
    let error = joined(interp, &stderr_seq)?;
    let cmd = attr(interp, &this, "args")?;
    Err(raise_global(
        interp,
        "TimeoutExpired",
        vec![cmd, orig_timeout],
        vec![
            ("output".to_string(), output),
            ("stderr".to_string(), error),
        ],
    ))
}

// ---------------------------------------------------------------------------
// Signals
// ---------------------------------------------------------------------------

/// `signal.<name>`.
fn signal_const(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let signal = interp.load_module("signal")?;
    attr(interp, &signal, name)
}

/// `os.kill(self.pid, sig)`.
fn os_kill(interp: &mut Interpreter, this: &Value, sig: Value) -> Result<Value> {
    let os = imported(interp, "os")?;
    let pid = attr(interp, this, "pid")?;
    method(interp, &os, "kill", &[pid, sig])
}

/// `Popen.send_signal(sig)`.
pub(super) fn send_signal(
    interp: &mut Interpreter,
    call_args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&args::POPEN_SEND_SIGNAL, call_args)?;
    let this = b.or_none(0);
    let sig = b.or_none(1);

    #[cfg(unix)]
    {
        method(interp, &this, "poll", &[])?;
        if !attr(interp, &this, "returncode")?.is_none() {
            return Ok(Value::none());
        }
        let this_for_kill = this.clone();
        match try_except(interp, "ProcessLookupError", move |interp| {
            os_kill(interp, &this_for_kill, sig)
        })? {
            Ok(_) | Err(_) => Ok(Value::none()),
        }
    }

    #[cfg(windows)]
    {
        if !attr(interp, &this, "returncode")?.is_none() {
            return Ok(Value::none());
        }
        let sigterm = signal_const(interp, "SIGTERM")?;
        if py_eq(interp, &sig, &sigterm)? {
            method(interp, &this, "terminate", &[])?;
            return Ok(Value::none());
        }
        for name in ["CTRL_C_EVENT", "CTRL_BREAK_EVENT"] {
            let event = signal_const(interp, name)?;
            if py_eq(interp, &sig, &event)? {
                os_kill(interp, &this, event)?;
                return Ok(Value::none());
            }
        }
        let shown = format_text(interp, &sig)?;
        Err(value_error(format!("Unsupported signal: {shown}")))
    }
}

/// `Popen.terminate()`.
pub(super) fn terminate(interp: &mut Interpreter, call_args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&args::POPEN_TERMINATE, call_args)?;
    let this = b.or_none(0);

    #[cfg(unix)]
    {
        let sigterm = signal_const(interp, "SIGTERM")?;
        method(interp, &this, "send_signal", &[sigterm])?;
        Ok(Value::none())
    }

    #[cfg(windows)]
    {
        if !attr(interp, &this, "returncode")?.is_none() {
            return Ok(Value::none());
        }
        let proc = proc_of(&this)?;
        if let Err(err) = proc.terminate() {
            // ERROR_ACCESS_DENIED is received when the process already died.
            if err.raw_os_error() != Some(5) {
                return Err(process::windows_os_error(&err));
            }
            const STILL_ACTIVE: u32 = 259;
            let rc = proc
                .exit_code()
                .map_err(|e| process::windows_os_error(&e))?;
            if rc == STILL_ACTIVE {
                return Err(process::windows_os_error(&err));
            }
            set_attr(interp, &this, "returncode", Value::int(i64::from(rc)))?;
        }
        Ok(Value::none())
    }
}

/// `Popen.kill()` (POSIX; on Windows `kill = terminate`).
#[cfg(unix)]
pub(super) fn kill(interp: &mut Interpreter, call_args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&args::POPEN_KILL, call_args)?;
    let this = b.or_none(0);
    let sigkill = signal_const(interp, "SIGKILL")?;
    method(interp, &this, "send_signal", &[sigkill])?;
    Ok(Value::none())
}
