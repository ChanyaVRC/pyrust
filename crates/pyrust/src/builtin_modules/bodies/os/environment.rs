//! Process-environment access, `_Environ` mapping, `putenv`/`unsetenv`,
//! `fsencode`/`fsdecode`, and `get_exec_path`.
//!
//! The process environment is the storage of record: there is no shadow map.
//! Every access controlled by PyRust is serialized through `ENV_LOCK`, which
//! also scopes the safety justification for Rust's unsafe mutation APIs.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{LazyLock, Mutex};

use crate::builtin_modules::bz2::support::method;
use crate::builtin_modules::cli_support::is_instance;
use crate::builtin_modules::genericpath::ops::{PathValue, fspath_resolve};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, NativeIterFrame, value_type_name_str};
use crate::value::{InstanceAttrs, PyClass, PyDict, PyInstance, PyKey, Value, ValueKind};

use super::arguments::{require_key_arg, require_no_user_args, require_self, require_str};

/// Serializes all environment access issued by this module.
///
/// This is best-effort protection: foreign threads and libraries can still
/// access the environment without taking PyRust's lock.
static ENV_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

#[cfg(unix)]
pub(crate) fn env_lock() -> std::sync::MutexGuard<'static, ()> {
    ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner())
}

pub(super) fn getenv(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    let mut key_value: Option<Value> = None;
    let mut default_value: Option<Value> = None;
    let mut key_from_keyword = false;
    let mut default_from_keyword = false;

    for (index, arg) in args.iter().enumerate() {
        match arg.name.as_deref() {
            Some("key") => {
                if key_value.is_some() {
                    return Err(PyError::named(
                        "TypeError",
                        format!("{fn_name}() got multiple values for argument 'key'"),
                    ));
                }
                key_value = Some(arg.value.clone());
                key_from_keyword = true;
            }
            Some("default") => {
                if default_value.is_some() {
                    return Err(PyError::named(
                        "TypeError",
                        format!("{fn_name}() got multiple values for argument 'default'"),
                    ));
                }
                default_value = Some(arg.value.clone());
                default_from_keyword = true;
            }
            Some(other) => {
                return Err(PyError::named(
                    "TypeError",
                    format!("{fn_name}() got an unexpected keyword argument '{other}'"),
                ));
            }
            None => match index {
                0 if !key_from_keyword => key_value = Some(arg.value.clone()),
                1 if !default_from_keyword => default_value = Some(arg.value.clone()),
                _ => {
                    return Err(PyError::named(
                        "TypeError",
                        format!("{fn_name}() takes 1 or 2 arguments ({} given)", args.len()),
                    ));
                }
            },
        }
    }

    let key_value = key_value.ok_or_else(|| {
        PyError::named(
            "TypeError",
            format!("{fn_name}() missing required argument: 'key'"),
        )
    })?;
    let key = require_str(fn_name, &key_value, "key")?;
    let default = default_value.unwrap_or_else(Value::none);

    let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    match environ_lookup(&key) {
        Some(value) => Ok(Value::string(value.to_string_lossy())),
        None => Ok(default),
    }
}

fn env_str_or_bytes(value: &Value, fn_name: &str, what: &str) -> Result<String> {
    match value.kind() {
        ValueKind::Str(s) => Ok(s.to_string()),
        ValueKind::Bytes(b) => Ok(String::from_utf8_lossy(b).into_owned()),
        _ => Err(PyError::named(
            "TypeError",
            format!(
                "{fn_name}() {what} must be str or bytes, not {}",
                value_type_name_str(value),
            ),
        )),
    }
}

/// `std::env::set_var`/`remove_var` panic on these; CPython raises `ValueError`.
/// Windows allows a leading `=` (hidden `=C:` names); POSIX rejects any `=`.
fn validate_env_name(key: &str) -> Result<()> {
    let eq_scan = if cfg!(windows) {
        key.strip_prefix('=').unwrap_or(key)
    } else {
        key
    };
    if key.is_empty() || key.contains('\0') || eq_scan.contains('=') {
        return Err(PyError::named(
            "ValueError",
            "illegal environment variable name".to_string(),
        ));
    }
    Ok(())
}

/// The value `os.environ` exposes for `key`: invalid names are absent and, as in
/// CPython (`nt.environ` skips them), Windows' hidden `=C:` variables are too.
/// The caller holds `ENV_LOCK`.
fn environ_lookup(key: &str) -> Option<std::ffi::OsString> {
    if validate_env_name(key).is_err() || (cfg!(windows) && key.starts_with('=')) {
        return None;
    }
    std::env::var_os(key)
}

/// Windows' CRT rejects a leading `=` in `_wputenv`, so CPython's `putenv`,
/// `unsetenv` and every `os.environ` write raise `OSError(EINVAL)` for the
/// hidden `=C:` names (after the `ValueError` checks and the audit event).
fn reject_hidden_name(key: &str) -> Result<()> {
    if cfg!(windows) && key.starts_with('=') {
        return Err(PyError::from_errno(22, None));
    }
    Ok(())
}

fn validate_env_pair(key: &str, value: &str) -> Result<()> {
    validate_env_name(key)?;
    if value.contains('\0') {
        return Err(PyError::named(
            "ValueError",
            "embedded null character".to_string(),
        ));
    }
    Ok(())
}

/// Windows folds names to upper case in `os.environ`, as CPython does.
fn environ_key_string(key: &std::ffi::OsStr) -> String {
    let key = key.to_string_lossy();
    if cfg!(windows) {
        key.to_uppercase()
    } else {
        key.into_owned()
    }
}

/// The environment as CPython's `os.environ` sees it: Windows' hidden
/// `=C:` drive-cwd variables are not listed.
fn environ_vars() -> impl Iterator<Item = (std::ffi::OsString, std::ffi::OsString)> {
    std::env::vars_os()
        .filter(|(key, _)| !(cfg!(windows) && key.as_encoded_bytes().first() == Some(&b'=')))
}

/// Receiver plus exactly one user argument.
fn require_one_arg(args: &[ExpandedCallArg], fn_name: &str) -> Result<()> {
    require_self(args, fn_name)?;
    if args.len() != 2 {
        return Err(PyError::named(
            "TypeError",
            format!(
                "{fn_name}() takes exactly 1 argument ({} given)",
                args.len() - 1
            ),
        ));
    }
    Ok(())
}

pub(super) fn putenv(
    interp: &mut Interpreter,
    name: &Value,
    value: &Value,
    fn_name: &str,
) -> Result<Value> {
    let key = env_str_or_bytes(name, fn_name, "name")?;
    let val = env_str_or_bytes(value, fn_name, "value")?;
    validate_env_pair(&key, &val)?;
    #[cfg(unix)]
    interp.emit_audit_event_with("os.putenv", |_| {
        Ok([
            Value::bytes(key.as_bytes().to_vec()),
            Value::bytes(val.as_bytes().to_vec()),
        ])
    })?;
    #[cfg(not(unix))]
    interp.emit_audit_event_with("os.putenv", |_| Ok([name.clone(), value.clone()]))?;
    reject_hidden_name(&key)?;
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: serialized by `ENV_LOCK`.
    unsafe { std::env::set_var(&key, &val) };
    Ok(Value::none())
}

pub(super) fn unsetenv(interp: &mut Interpreter, name: &Value, fn_name: &str) -> Result<Value> {
    let key = env_str_or_bytes(name, fn_name, "name")?;
    validate_env_name(&key)?;
    #[cfg(unix)]
    interp.emit_audit_event_with("os.unsetenv", |_| {
        Ok([Value::bytes(key.as_bytes().to_vec())])
    })?;
    #[cfg(not(unix))]
    interp.emit_audit_event_with("os.unsetenv", |_| Ok([name.clone()]))?;
    reject_hidden_name(&key)?;
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: serialized by `ENV_LOCK`.
    unsafe { std::env::remove_var(&key) };
    Ok(Value::none())
}

pub(super) fn fsencode(interp: &mut Interpreter, filename: &Value) -> Result<Value> {
    match fspath_resolve(interp, filename)? {
        PathValue::Bytes(b) => Ok(Value::bytes(b)),
        PathValue::Str(s) => {
            let errors = if cfg!(windows) {
                "strict"
            } else {
                "surrogateescape"
            };
            pyrust_builtins::string::encode_str_to_bytes(&s, "utf-8", errors)
        }
    }
}

pub(super) fn fsdecode(interp: &mut Interpreter, filename: &Value) -> Result<Value> {
    match fspath_resolve(interp, filename)? {
        PathValue::Str(s) => Ok(Value::string(s)),
        PathValue::Bytes(b) => {
            let errors = if cfg!(windows) {
                "strict"
            } else {
                "surrogateescape"
            };
            pyrust_builtins::bytes::decode_bytes(&b, "utf-8", errors)
        }
    }
}

/// CPython 3.12 `os.get_exec_path(env=None)`.
pub(super) fn get_exec_path(interp: &mut Interpreter, env: Option<&Value>) -> Result<Value> {
    let pathsep_str = if cfg!(windows) { ";" } else { ":" };
    let defpath_str = if cfg!(windows) {
        ".;C:\\bin"
    } else {
        "/bin:/usr/bin"
    };
    let supports_bytes_environ = cfg!(unix);

    let path_val: Option<Value> = match env {
        None => {
            let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            std::env::var_os("PATH").map(|v| Value::string(v.to_string_lossy()))
        }
        Some(v) if v.is_none() => {
            let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            std::env::var_os("PATH").map(|v| Value::string(v.to_string_lossy()))
        }
        Some(mapping) => {
            let mut str_path: Option<Value> = None;
            let mut bytes_path: Option<Value> = None;
            if let ValueKind::Dict(d) = mapping.kind() {
                str_path = d.get(&PyKey::str_from("PATH")).cloned();
                if supports_bytes_environ {
                    bytes_path = d.get(&PyKey::bytes_from(b"PATH")).cloned();
                }
            } else if let Ok(get_m) = interp.get_attr(mapping, "get") {
                let s_res = interp.call_function_expanded(
                    get_m.clone(),
                    &[ExpandedCallArg {
                        name: None,
                        value: Value::string("PATH"),
                    }],
                )?;
                if !s_res.is_none() {
                    str_path = Some(s_res);
                }
                if supports_bytes_environ {
                    let b_res = interp.call_function_expanded(
                        get_m,
                        &[ExpandedCallArg {
                            name: None,
                            value: Value::bytes(b"PATH".to_vec()),
                        }],
                    )?;
                    if !b_res.is_none() {
                        bytes_path = Some(b_res);
                    }
                }
            }
            if str_path.is_some() && bytes_path.is_some() {
                return Err(PyError::named(
                    "ValueError",
                    "env cannot contain 'PATH' and b'PATH' keys".to_string(),
                ));
            }
            str_path.or(bytes_path)
        }
    };

    let Some(path_val) = path_val else {
        return Ok(Value::list(
            defpath_str.split(pathsep_str).map(Value::string).collect(),
        ));
    };

    let path_str = match path_val.kind() {
        ValueKind::Str(s) => s.to_string(),
        ValueKind::Bytes(_) if supports_bytes_environ => {
            let decoded = fsdecode(interp, &path_val)?;
            decoded.as_str().unwrap_or_default().to_string()
        }
        _ => {
            return Err(PyError::named(
                "TypeError",
                format!(
                    "get_exec_path() PATH value must be str, not {}",
                    value_type_name_str(&path_val),
                ),
            ));
        }
    };
    Ok(Value::list(
        path_str.split(pathsep_str).map(Value::string).collect(),
    ))
}

pub(super) fn environ_getitem(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    let key = require_key_arg(fn_name, args)?;
    let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    match environ_lookup(&key) {
        Some(value) => Ok(Value::string(value.to_string_lossy())),
        None => Err(PyError::key_error(Value::string(key))),
    }
}

pub(super) fn environ_setitem(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    fn_name: &str,
) -> Result<Value> {
    require_self(args, fn_name)?;
    if args.len() != 3 {
        return Err(PyError::named(
            "TypeError",
            format!("__setitem__ takes 2 arguments ({} given)", args.len() - 1),
        ));
    }
    let key = require_str(fn_name, &args[1].value, "key")?;
    let value = require_str(fn_name, &args[2].value, "value")?;
    validate_env_pair(&key, &value)?;
    #[cfg(unix)]
    interp.emit_audit_event_with("os.putenv", |_| {
        Ok([
            Value::bytes(key.as_bytes().to_vec()),
            Value::bytes(value.as_bytes().to_vec()),
        ])
    })?;
    #[cfg(not(unix))]
    interp.emit_audit_event_with("os.putenv", |_| {
        Ok([Value::string(&key), Value::string(&value)])
    })?;
    reject_hidden_name(&key)?;
    let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    // SAFETY: all process-environment access controlled by this module holds `ENV_LOCK`.
    unsafe { std::env::set_var(&key, &value) };
    Ok(Value::none())
}

pub(super) fn environ_delitem(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    fn_name: &str,
) -> Result<Value> {
    let key = require_key_arg(fn_name, args)?;
    validate_env_name(&key)?;
    #[cfg(unix)]
    interp.emit_audit_event_with("os.unsetenv", |_| {
        Ok([Value::bytes(key.as_bytes().to_vec())])
    })?;
    #[cfg(not(unix))]
    interp.emit_audit_event_with("os.unsetenv", |_| Ok([Value::string(&key)]))?;
    // CPython's `unsetenv` rejects a leading `=` on Windows before `_data` is consulted.
    reject_hidden_name(&key)?;
    let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    if environ_lookup(&key).is_none() {
        return Err(PyError::key_error(Value::string(key)));
    }
    // SAFETY: the presence check and mutation are serialized by `ENV_LOCK`.
    unsafe { std::env::remove_var(&key) };
    Ok(Value::none())
}

pub(super) fn environ_contains(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    let key = require_key_arg(fn_name, args)?;
    let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    Ok(Value::bool_(environ_lookup(&key).is_some()))
}

pub(super) fn environ_iter(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    require_self(args, fn_name)?;
    if args.len() != 1 {
        return Err(PyError::named(
            "TypeError",
            format!("__iter__ takes no arguments ({} given)", args.len() - 1),
        ));
    }

    let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let keys = environ_vars()
        .map(|(key, _)| Value::string(environ_key_string(&key)))
        .collect();
    Ok(Value::generator(Box::new(NativeIterFrame::generator(keys))))
}

pub(super) fn environ_len(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    require_self(args, fn_name)?;
    if args.len() != 1 {
        return Err(PyError::named(
            "TypeError",
            format!("__len__ takes no arguments ({} given)", args.len() - 1),
        ));
    }
    let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    Ok(Value::int(environ_vars().count() as i64))
}

pub(super) fn environ_repr(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    require_self(args, fn_name)?;
    let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let count = environ_vars().count();
    Ok(Value::string(format!("environ({{...{count} entries...}})")))
}

pub(super) fn environ_get(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    require_self(args, fn_name)?;
    if args.len() < 2 || args.len() > 3 {
        return Err(PyError::named(
            "TypeError",
            format!("get() takes 1 or 2 arguments ({} given)", args.len() - 1),
        ));
    }
    let key = require_str(fn_name, &args[1].value, "key")?;
    let default = args
        .get(2)
        .map(|arg| arg.value.clone())
        .unwrap_or_else(Value::none);

    let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    match environ_lookup(&key) {
        Some(value) => Ok(Value::string(value.to_string_lossy())),
        None => Ok(default),
    }
}

pub(super) fn environ_keys(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    require_no_user_args(args, fn_name, "keys")?;
    let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let keys = environ_vars()
        .map(|(key, _)| Value::string(environ_key_string(&key)))
        .collect();
    Ok(Value::list(keys))
}

pub(super) fn environ_values(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    require_no_user_args(args, fn_name, "values")?;
    let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let values = environ_vars()
        .map(|(_, value)| Value::string(value.to_string_lossy()))
        .collect();
    Ok(Value::list(values))
}

pub(super) fn environ_items(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    require_no_user_args(args, fn_name, "items")?;
    let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let items = environ_vars()
        .map(|(key, value)| {
            Value::tuple(vec![
                Value::string(environ_key_string(&key)),
                Value::string(value.to_string_lossy()),
            ])
        })
        .collect();
    Ok(Value::list(items))
}

/// `os.environ.copy()`: a plain `dict` snapshot, not another `_Environ`.
pub(super) fn environ_copy(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    require_no_user_args(args, fn_name, "copy")?;
    let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let mut dict = PyDict::default();
    for (key, value) in environ_vars() {
        dict.insert(
            PyKey::str_from(environ_key_string(&key)),
            Value::string(value.to_string_lossy()),
        );
    }
    Ok(Value::dict(dict))
}

/// CPython 3.12 `_Environ.setdefault(key, value)`: `value` is required.
pub(super) fn environ_setdefault(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    fn_name: &str,
) -> Result<Value> {
    require_self(args, fn_name)?;
    if args.len() != 3 {
        return Err(PyError::named(
            "TypeError",
            format!(
                "_Environ.setdefault() takes exactly 2 arguments ({} given)",
                args.len() - 1
            ),
        ));
    }
    let present = environ_contains(&args[..2], fn_name)?;
    if !matches!(present.kind(), ValueKind::Bool(true)) {
        environ_setitem(interp, args, fn_name)?;
    }
    environ_getitem(&args[..2], fn_name)
}

/// `os.environ | other` (`other | os.environ` when `reflected`): a plain
/// `dict`, or `NotImplemented` unless `other` is a `collections.abc.Mapping`.
pub(super) fn environ_or(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    fn_name: &str,
    reflected: bool,
) -> Result<Value> {
    require_one_arg(args, fn_name)?;
    let (this, other) = (&args[0].value, &args[1].value);
    let abc = interp.load_module("collections.abc")?;
    let mapping = interp.get_attr(&abc, "Mapping")?;
    if !is_instance(interp, other, &mapping)? {
        return Ok(Value::not_implemented());
    }
    let merged = Value::dict(PyDict::default());
    let (first, second) = if reflected {
        (other, this)
    } else {
        (this, other)
    };
    method(interp, &merged, "update", std::slice::from_ref(first))?;
    method(interp, &merged, "update", std::slice::from_ref(second))?;
    Ok(merged)
}

/// `os.environ |= other`: `update(other)`, then the same object.
pub(super) fn environ_ior(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    fn_name: &str,
) -> Result<Value> {
    require_one_arg(args, fn_name)?;
    let this = &args[0].value;
    method(interp, this, "update", std::slice::from_ref(&args[1].value))?;
    Ok(this.clone())
}

/// `os.environ.encodekey/decodekey/encodevalue/decodevalue`: `str` on
/// Windows (names upper-cased), `bytes` on POSIX.
pub(super) fn environ_codec(
    args: &[ExpandedCallArg],
    fn_name: &str,
    is_key: bool,
    encode: bool,
) -> Result<Value> {
    require_one_arg(args, fn_name)?;
    let arg = &args[1].value;
    match (cfg!(windows), encode, arg.kind()) {
        (true, false, _) => Ok(arg.clone()),
        (true, true, ValueKind::Str(s)) => Ok(Value::string(if is_key {
            s.to_uppercase()
        } else {
            s.to_string()
        })),
        (false, true, ValueKind::Str(s)) => {
            pyrust_builtins::string::encode_str_to_bytes(s, "utf-8", "surrogateescape")
        }
        (false, false, ValueKind::Bytes(b)) => {
            pyrust_builtins::bytes::decode_bytes(b, "utf-8", "surrogateescape")
        }
        (false, false, _) => Err(PyError::named(
            "AttributeError",
            format!(
                "'{}' object has no attribute 'decode'",
                value_type_name_str(arg)
            ),
        )),
        (_, true, _) => Err(PyError::named(
            "TypeError",
            format!("str expected, not {}", value_type_name_str(arg)),
        )),
    }
}

/// `os.environ.pop(key[, default])`.
pub(super) fn environ_pop(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    fn_name: &str,
) -> Result<Value> {
    require_self(args, fn_name)?;
    if !(2..=3).contains(&args.len()) {
        return Err(PyError::named(
            "TypeError",
            format!("pop() takes 1 or 2 arguments ({} given)", args.len() - 1),
        ));
    }
    let present = environ_contains(&args[..2], fn_name)?;
    if !matches!(present.kind(), ValueKind::Bool(true)) {
        return match args.get(2) {
            Some(default) => Ok(default.value.clone()),
            None => environ_getitem(&args[..2], fn_name),
        };
    }
    let value = environ_getitem(&args[..2], fn_name)?;
    environ_delitem(interp, &args[..2], fn_name)?;
    Ok(value)
}

/// `os.environ.popitem()`: remove and return one `(key, value)` pair.
pub(super) fn environ_popitem(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    fn_name: &str,
) -> Result<Value> {
    require_no_user_args(args, fn_name, "popitem")?;
    let first = {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        environ_vars().next()
    };
    let Some((key, value)) = first else {
        return Err(PyError::named("KeyError", String::new()));
    };
    let key = Value::string(environ_key_string(&key));
    let target = [
        args[0].clone(),
        ExpandedCallArg {
            name: None,
            value: key.clone(),
        },
    ];
    environ_delitem(interp, &target, fn_name)?;
    Ok(Value::tuple(vec![
        key,
        Value::string(value.to_string_lossy()),
    ]))
}

/// `os.environ.clear()`: unset every variable that `unsetenv` accepts.
pub(super) fn environ_clear(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    fn_name: &str,
) -> Result<Value> {
    require_no_user_args(args, fn_name, "clear")?;
    let keys: Vec<String> = {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        environ_vars()
            .map(|(key, _)| environ_key_string(&key))
            .collect()
    };
    for key in keys
        .into_iter()
        .filter(|key| validate_env_name(key).is_ok())
    {
        let target = [
            args[0].clone(),
            ExpandedCallArg {
                name: None,
                value: Value::string(key),
            },
        ];
        // Another thread may have removed the name since the snapshot.
        let _ = environ_delitem(interp, &target, fn_name);
    }
    Ok(Value::none())
}

/// `os.environ.update(other=(), /, **kwds)`: merge into a `dict` first (the
/// accepted shapes are `dict.update`'s), then set each pair.
pub(super) fn environ_update(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    fn_name: &str,
) -> Result<Value> {
    require_self(args, fn_name)?;
    let merged = Value::dict(PyDict::default());
    let update = interp.get_attr(&merged, "update")?;
    interp.call_function_expanded(update, &args[1..])?;
    let items = method(interp, &merged, "items", &[])?;
    for item in interp.collect_iterable(&items)? {
        let ValueKind::Tuple(pair) = item.kind() else {
            continue;
        };
        let target = [
            args[0].clone(),
            ExpandedCallArg {
                name: None,
                value: pair[0].clone(),
            },
            ExpandedCallArg {
                name: None,
                value: pair[1].clone(),
            },
        ];
        environ_setitem(interp, &target, fn_name)?;
    }
    Ok(Value::none())
}

/// Build one generation-local `_Environ` class and its singleton instance.
pub(super) fn make_environ_instance(methods: &'static [(&'static str, &'static str)]) -> Value {
    let mut class_attrs = indexmap::IndexMap::new();
    for &(short_name, registry_name) in methods {
        class_attrs.insert(
            short_name.to_string(),
            Value::builtin_function(registry_name),
        );
    }
    class_attrs.insert("__module__".to_string(), Value::string("os"));
    let class = Rc::new(RefCell::new(PyClass::new(
        "_Environ",
        "_Environ",
        None,
        class_attrs,
    )));
    Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class,
        attrs: InstanceAttrs::new(),
    })))
}
