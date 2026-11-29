//! The exception classes, `CompletedProcess`, the Windows `STARTUPINFO` /
//! `Handle` classes and the module-level functions of `Lib/subprocess.py`:
//! `call`, `check_call`, `check_output`, `run`, `list2cmdline`,
//! `getstatusoutput`, `getoutput` and the private helpers.

use std::cell::RefCell;

use crate::ast::{BinaryOp, UnaryOp};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{Value, ValueKind};

use super::args::{self, bind};
use super::popen::next_item;
use super::support::{
    attr, builtin, call, call_kw, call_owned, catch, compare, fsdecode, global, imported,
    isinstance, method, method_kw, percent, raise_global, repr_of, set_attr, small_int, text,
    truthy, value_error, with_statement,
};

// ---------------------------------------------------------------------------
// Exceptions
// ---------------------------------------------------------------------------

/// `CalledProcessError.__init__(self, returncode, cmd, output=None,
/// stderr=None)`.
pub(super) fn cpe_init(interp: &mut Interpreter, call_args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&args::CPE_INIT, call_args)?;
    let this = b.or_none(0);
    set_attr(interp, &this, "returncode", b.or_none(1))?;
    set_attr(interp, &this, "cmd", b.or_none(2))?;
    set_attr(interp, &this, "output", b.or_none(3))?;
    set_attr(interp, &this, "stderr", b.or_none(4))?;
    Ok(Value::none())
}

/// `CalledProcessError.__str__`: the exit status, or the signal for a
/// negative return code (`signal.Signals(-returncode)`).
pub(super) fn cpe_str(interp: &mut Interpreter, call_args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&args::CPE_STR, call_args)?;
    let this = b.or_none(0);
    let rc = attr(interp, &this, "returncode")?;
    let cmd = attr(interp, &this, "cmd")?;
    if truthy(interp, &rc)? && compare(interp, &rc, BinaryOp::Lt, &Value::int(0))? {
        let signal = interp.load_module("signal")?;
        let signals = attr(interp, &signal, "Signals")?;
        let sig = interp.eval_unary(rc.clone(), UnaryOp::Neg)?;
        return match catch(interp, |interp| {
            call(interp, signals, std::slice::from_ref(&sig))
        })? {
            Ok(member) => percent(interp, "Command '%s' died with %r.", vec![cmd, member]),
            Err(caught) if caught.is("ValueError") => {
                caught.handled();
                let sig = interp.eval_unary(rc, UnaryOp::Neg)?;
                percent(
                    interp,
                    "Command '%s' died with unknown signal %d.",
                    vec![cmd, sig],
                )
            }
            Err(caught) => Err(caught.reraise()),
        };
    }
    percent(
        interp,
        "Command '%s' returned non-zero exit status %d.",
        vec![cmd, rc],
    )
}

/// `TimeoutExpired.__init__(self, cmd, timeout, output=None, stderr=None)`.
pub(super) fn te_init(interp: &mut Interpreter, call_args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&args::TE_INIT, call_args)?;
    let this = b.or_none(0);
    set_attr(interp, &this, "cmd", b.or_none(1))?;
    set_attr(interp, &this, "timeout", b.or_none(2))?;
    set_attr(interp, &this, "output", b.or_none(3))?;
    set_attr(interp, &this, "stderr", b.or_none(4))?;
    Ok(Value::none())
}

/// `TimeoutExpired.__str__`.
pub(super) fn te_str(interp: &mut Interpreter, call_args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&args::TE_STR, call_args)?;
    let this = b.or_none(0);
    let cmd = attr(interp, &this, "cmd")?;
    let timeout = attr(interp, &this, "timeout")?;
    percent(
        interp,
        "Command '%s' timed out after %s seconds",
        vec![cmd, timeout],
    )
}

/// The `stdout` property of both exceptions: an alias of `output`.
pub(super) fn stdout_alias(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    attr(interp, this, "output")
}

/// `exc.stdout = value`: sets `output`.
pub(super) fn set_stdout_alias(
    interp: &mut Interpreter,
    this: &Value,
    value: Value,
) -> Result<Value> {
    set_attr(interp, this, "output", value)?;
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// CompletedProcess
// ---------------------------------------------------------------------------

/// `CompletedProcess.__init__(self, args, returncode, stdout=None,
/// stderr=None)`.
pub(super) fn cp_init(interp: &mut Interpreter, call_args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&args::CP_INIT, call_args)?;
    let this = b.or_none(0);
    set_attr(interp, &this, "args", b.or_none(1))?;
    set_attr(interp, &this, "returncode", b.or_none(2))?;
    set_attr(interp, &this, "stdout", b.or_none(3))?;
    set_attr(interp, &this, "stderr", b.or_none(4))?;
    Ok(Value::none())
}

/// `CompletedProcess.__repr__`.
pub(super) fn cp_repr(interp: &mut Interpreter, call_args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&args::CP_REPR, call_args)?;
    let this = b.or_none(0);
    let mut fields = Vec::with_capacity(4);
    for name in ["args", "returncode"] {
        let value = attr(interp, &this, name)?;
        fields.push(format!("{name}={}", repr_of(interp, &value)?));
    }
    for name in ["stdout", "stderr"] {
        let value = attr(interp, &this, name)?;
        if !value.is_none() {
            fields.push(format!("{name}={}", repr_of(interp, &value)?));
        }
    }
    let cls = crate::interpreter::value_class(&this);
    let cls_name = attr(interp, &cls, "__name__")?;
    let cls_name = super::support::format_text(interp, &cls_name)?;
    Ok(Value::string(format!("{cls_name}({})", fields.join(", "))))
}

/// `CompletedProcess.check_returncode()`.
pub(super) fn cp_check_returncode(
    interp: &mut Interpreter,
    call_args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&args::CP_CHECK_RETURNCODE, call_args)?;
    let this = b.or_none(0);
    let rc = attr(interp, &this, "returncode")?;
    if truthy(interp, &rc)? {
        let cmd = attr(interp, &this, "args")?;
        let stdout = attr(interp, &this, "stdout")?;
        let stderr = attr(interp, &this, "stderr")?;
        return Err(raise_global(
            interp,
            "CalledProcessError",
            vec![rc, cmd, stdout, stderr],
            Vec::new(),
        ));
    }
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// Windows: STARTUPINFO and Handle
// ---------------------------------------------------------------------------

/// `STARTUPINFO.__init__(self, *, dwFlags=0, hStdInput=None, ...)`.
#[cfg(windows)]
pub(super) fn startupinfo_init(
    interp: &mut Interpreter,
    call_args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&args::STARTUPINFO_INIT, call_args)?;
    let this = b.or_none(0);
    set_attr(interp, &this, "dwFlags", b.or(1, || Value::int(0)))?;
    set_attr(interp, &this, "hStdInput", b.or_none(2))?;
    set_attr(interp, &this, "hStdOutput", b.or_none(3))?;
    set_attr(interp, &this, "hStdError", b.or_none(4))?;
    set_attr(interp, &this, "wShowWindow", b.or(5, || Value::int(0)))?;
    let attribute_list = b.or_none(6);
    let attribute_list = if truthy(interp, &attribute_list)? {
        attribute_list
    } else {
        let dict = builtin(interp, "dict")?;
        call_kw(
            interp,
            dict,
            &[],
            &[("handle_list", Value::list(Vec::new()))],
        )?
    };
    set_attr(interp, &this, "lpAttributeList", attribute_list)?;
    Ok(Value::none())
}

/// `STARTUPINFO.copy()`.
#[cfg(windows)]
pub(super) fn startupinfo_copy(
    interp: &mut Interpreter,
    call_args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&args::STARTUPINFO_COPY, call_args)?;
    let this = b.or_none(0);
    let attribute_list = attr(interp, &this, "lpAttributeList")?;
    let attr_list = method(interp, &attribute_list, "copy", &[])?;
    let key = Value::string("handle_list");
    if compare(interp, &key, BinaryOp::In, &attr_list)? {
        let handles = crate::builtin_modules::operator::getitem_value(
            interp,
            attr_list.clone(),
            key.clone(),
        )?;
        let list = builtin(interp, "list")?;
        let handles = call(interp, list, &[handles])?;
        method(interp, &attr_list, "__setitem__", &[key, handles])?;
    }
    let mut kw = Vec::new();
    for name in [
        "dwFlags",
        "hStdInput",
        "hStdOutput",
        "hStdError",
        "wShowWindow",
    ] {
        kw.push((name.to_string(), attr(interp, &this, name)?));
    }
    kw.push(("lpAttributeList".to_string(), attr_list));
    let class = global("STARTUPINFO")?;
    call_owned(interp, class, Vec::new(), kw)
}

/// `int(self)`.
#[cfg(windows)]
fn int_of(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let int = builtin(interp, "int")?;
    call(interp, int, std::slice::from_ref(this))
}

/// `Handle.Close(self, CloseHandle=_winapi.CloseHandle)`.
#[cfg(windows)]
pub(super) fn handle_close(
    interp: &mut Interpreter,
    call_args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&args::HANDLE_CLOSE, call_args)?;
    let this = b.or_none(0);
    let close_handle = b.take(1);
    let closed = attr(interp, &this, "closed")?;
    if !truthy(interp, &closed)? {
        set_attr(interp, &this, "closed", Value::bool_(true))?;
        match close_handle {
            Some(close_handle) => {
                call(interp, close_handle, std::slice::from_ref(&this))?;
            }
            None => {
                let raw = int_of(interp, &this)?;
                let raw = super::support::int_i64(&raw).unwrap_or(-1);
                // SAFETY: `CloseHandle` takes any value; an invalid handle is
                // reported as an error.
                let ok = unsafe {
                    windows_sys::Win32::Foundation::CloseHandle(
                        raw as isize as windows_sys::Win32::Foundation::HANDLE,
                    )
                };
                if ok == 0 {
                    return Err(super::process::windows_os_error(
                        &std::io::Error::last_os_error(),
                    ));
                }
            }
        }
    }
    Ok(Value::none())
}

/// `Handle.Detach(self)`.
#[cfg(windows)]
pub(super) fn handle_detach(
    interp: &mut Interpreter,
    call_args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&args::HANDLE_DETACH, call_args)?;
    let this = b.or_none(0);
    let closed = attr(interp, &this, "closed")?;
    if !truthy(interp, &closed)? {
        set_attr(interp, &this, "closed", Value::bool_(true))?;
        return int_of(interp, &this);
    }
    Err(value_error("already closed"))
}

/// `Handle.__repr__(self)`: `"%s(%d)" % (self.__class__.__name__, int(self))`.
#[cfg(windows)]
pub(super) fn handle_repr(
    interp: &mut Interpreter,
    call_args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&args::HANDLE_REPR, call_args)?;
    let this = b.or_none(0);
    let cls = attr(interp, &this, "__class__")?;
    let name = attr(interp, &cls, "__name__")?;
    let value = int_of(interp, &this)?;
    percent(interp, "%s(%d)", vec![name, value])
}

// ---------------------------------------------------------------------------
// Private module helpers
// ---------------------------------------------------------------------------

/// `_cleanup()`: reap the children of finalized `Popen` objects still
/// running when their `__del__` ran (POSIX).
#[cfg(unix)]
pub(super) fn cleanup(interp: &mut Interpreter, call_args: &[ExpandedCallArg]) -> Result<Value> {
    bind(&args::CLEANUP, call_args)?;
    let active = global("_active")?;
    if active.is_none() {
        return Ok(Value::none());
    }
    let snapshot = match active.kind() {
        ValueKind::List(items) => items.to_vec(),
        _ => to_vec(interp, &active)?,
    };
    let sys = imported(interp, "sys")?;
    let maxsize = attr(interp, &sys, "maxsize")?;
    for inst in snapshot {
        let res = method_kw(
            interp,
            &inst,
            "_internal_poll",
            &[],
            &[("_deadstate", maxsize.clone())],
        )?;
        if !res.is_none() {
            match catch(interp, |interp| {
                method(interp, &active, "remove", std::slice::from_ref(&inst))
            })? {
                Ok(_) => {}
                Err(caught) if caught.is("ValueError") => caught.handled(),
                Err(caught) => return Err(caught.reraise()),
            }
        }
    }
    Ok(Value::none())
}

/// `list(iterable)`.
fn to_vec(interp: &mut Interpreter, iterable: &Value) -> Result<Vec<Value>> {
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

/// `'-' + opt * count` for a positive flag count.
fn repeated_flag(prefix: &str, opt: &str, count: i64) -> String {
    let n = usize::try_from(count).unwrap_or(0).min(64);
    format!("{prefix}{}", opt.repeat(n))
}

/// `_optim_args_from_interpreter_flags()`.
pub(super) fn optim_args_from_interpreter_flags(
    interp: &mut Interpreter,
    call_args: &[ExpandedCallArg],
) -> Result<Value> {
    bind(&args::OPTIM_ARGS, call_args)?;
    let sys = imported(interp, "sys")?;
    let flags = attr(interp, &sys, "flags")?;
    let value = attr(interp, &flags, "optimize")?;
    let mut out = Vec::new();
    if compare(interp, &value, BinaryOp::Gt, &Value::int(0))? {
        out.push(Value::string(repeated_flag(
            "-",
            "O",
            small_int(&value).unwrap_or(1),
        )));
    }
    Ok(Value::list(out))
}

/// `_args_from_interpreter_flags()`: the command-line arguments reproducing
/// `sys.flags`, `sys.warnoptions` and `sys._xoptions`.
pub(super) fn args_from_interpreter_flags(
    interp: &mut Interpreter,
    call_args: &[ExpandedCallArg],
) -> Result<Value> {
    bind(&args::ARGS_FROM_FLAGS, call_args)?;
    let optim = global("_optim_args_from_interpreter_flags")?;
    let optim = call(interp, optim, &[])?;
    let mut out = to_vec(interp, &optim)?;
    let sys = imported(interp, "sys")?;
    let flags = attr(interp, &sys, "flags")?;
    for (flag, opt) in [
        ("debug", "d"),
        ("dont_write_bytecode", "B"),
        ("no_site", "S"),
        ("verbose", "v"),
        ("bytes_warning", "b"),
        ("quiet", "q"),
    ] {
        let value = attr(interp, &flags, flag)?;
        if compare(interp, &value, BinaryOp::Gt, &Value::int(0))? {
            out.push(Value::string(repeated_flag(
                "-",
                opt,
                small_int(&value).unwrap_or(1),
            )));
        }
    }
    let isolated = attr(interp, &flags, "isolated")?;
    if truthy(interp, &isolated)? {
        out.push(Value::string("-I"));
    } else {
        for (flag, opt) in [
            ("ignore_environment", "-E"),
            ("no_user_site", "-s"),
            ("safe_path", "-P"),
        ] {
            let value = attr(interp, &flags, flag)?;
            if truthy(interp, &value)? {
                out.push(Value::string(opt));
            }
        }
    }

    // -W options
    let warnoptions = attr(interp, &sys, "warnoptions")?;
    let warnopts = Value::list(to_vec(interp, &warnoptions)?);
    let xoptions =
        match crate::builtin_modules::bz2::support::getattr_opt(interp, &sys, "_xoptions")? {
            Some(xoptions) => xoptions,
            None => {
                let dict = builtin(interp, "dict")?;
                call(interp, dict, &[])?
            }
        };
    let bytes_warning = attr(interp, &flags, "bytes_warning")?;
    let dev_mode = attr(interp, &flags, "dev_mode")?;
    if compare(interp, &bytes_warning, BinaryOp::Gt, &Value::int(1))? {
        method(
            interp,
            &warnopts,
            "remove",
            &[Value::string("error::BytesWarning")],
        )?;
    } else if truthy(interp, &bytes_warning)? {
        method(
            interp,
            &warnopts,
            "remove",
            &[Value::string("default::BytesWarning")],
        )?;
    }
    let dev_mode = truthy(interp, &dev_mode)?;
    if dev_mode {
        method(interp, &warnopts, "remove", &[Value::string("default")])?;
    }
    for opt in to_vec(interp, &warnopts)? {
        let joined = interp.eval_binary(Value::string("-W"), BinaryOp::Add, opt)?;
        out.push(joined);
    }

    // -X options
    if dev_mode {
        out.push(Value::string("-X"));
        out.push(Value::string("dev"));
    }
    for opt in [
        "faulthandler",
        "tracemalloc",
        "importtime",
        "frozen_modules",
        "showrefcount",
        "utf8",
    ] {
        let key = Value::string(opt);
        if compare(interp, &key, BinaryOp::In, &xoptions)? {
            let value =
                crate::builtin_modules::operator::getitem_value(interp, xoptions.clone(), key)?;
            let arg = if matches!(value.kind(), ValueKind::Bool(true)) {
                Value::string(opt)
            } else {
                percent(interp, "%s=%s", vec![Value::string(opt), value])?
            };
            out.push(Value::string("-X"));
            out.push(arg);
        }
    }
    Ok(Value::list(out))
}

/// `_text_encoding()`: the default text encoding (`EncodingWarning` under
/// `-X warn_default_encoding`).
pub(super) fn text_encoding(
    interp: &mut Interpreter,
    call_args: &[ExpandedCallArg],
) -> Result<Value> {
    bind(&args::TEXT_ENCODING, call_args)?;
    let sys = imported(interp, "sys")?;
    let flags = attr(interp, &sys, "flags")?;
    let warn_default = attr(interp, &flags, "warn_default_encoding")?;
    if truthy(interp, &warn_default)? {
        let warnings = imported(interp, "warnings")?;
        let category = builtin(interp, "EncodingWarning")?;
        method(
            interp,
            &warnings,
            "warn",
            &[
                Value::string("'encoding' argument not specified."),
                category,
                Value::int(1),
            ],
        )?;
    }
    let utf8_mode = attr(interp, &flags, "utf8_mode")?;
    if truthy(interp, &utf8_mode)? {
        return Ok(Value::string("utf-8"));
    }
    let locale = imported(interp, "locale")?;
    method(interp, &locale, "getencoding", &[])
}

/// `_use_posix_spawn()`: whether `posix_spawn()` reports errors properly.
pub(super) fn use_posix_spawn(
    interp: &mut Interpreter,
    call_args: &[ExpandedCallArg],
) -> Result<Value> {
    bind(&args::USE_POSIX_SPAWN, call_args)?;
    #[cfg(windows)]
    {
        let _ = interp;
        Ok(Value::bool_(false))
    }
    #[cfg(unix)]
    {
        let os = imported(interp, "os")?;
        if !crate::builtin_modules::bz2::support::hasattr(interp, &os, "posix_spawn")? {
            return Ok(Value::bool_(false));
        }
        let sys = imported(interp, "sys")?;
        let platform = attr(interp, &sys, "platform")?;
        let platform = super::support::str_text(&platform).unwrap_or_default();
        if platform == "darwin" || platform == "sunos5" {
            return Ok(Value::bool_(true));
        }
        let ver = match catch(interp, |interp| {
            method(
                interp,
                &os,
                "confstr",
                &[Value::string("CS_GNU_LIBC_VERSION")],
            )
        })? {
            Ok(ver) => ver,
            Err(caught)
                if caught.is("AttributeError")
                    || caught.is("ValueError")
                    || caught.is("OSError") =>
            {
                caught.handled();
                return Ok(Value::bool_(false));
            }
            Err(caught) => return Err(caught.reraise()),
        };
        // parse 'glibc 2.28' as ('glibc', (2, 28))
        let Some(ver) = super::support::str_text(&ver) else {
            return Ok(Value::bool_(false));
        };
        let mut parts = ver.splitn(2, char::is_whitespace);
        let (Some(libc), Some(rest)) = (parts.next(), parts.next().map(str::trim)) else {
            return Ok(Value::bool_(false));
        };
        let version: Option<Vec<u64>> = rest.split('.').map(|p| p.parse().ok()).collect();
        let Some(version) = version else {
            return Ok(Value::bool_(false));
        };
        Ok(Value::bool_(
            platform == "linux" && libc == "glibc" && version.as_slice() >= [2, 24].as_slice(),
        ))
    }
}

// ---------------------------------------------------------------------------
// Module functions
// ---------------------------------------------------------------------------

/// The keyword arguments of a `**kwargs` call, in call order.
struct Kwargs(Vec<(String, Value)>);

impl Kwargs {
    /// `kwargs.get(name)`.
    fn get(&self, name: &str) -> Value {
        self.0
            .iter()
            .find(|(k, _)| k == name)
            .map_or_else(Value::none, |(_, v)| v.clone())
    }

    /// `name in kwargs`.
    fn contains(&self, name: &str) -> bool {
        self.0.iter().any(|(k, _)| k == name)
    }

    /// `kwargs[name] = value`.
    fn set(&mut self, name: &str, value: Value) {
        match self.0.iter_mut().find(|(k, _)| k == name) {
            Some(slot) => slot.1 = value,
            None => self.0.push((name.to_string(), value)),
        }
    }
}

/// `Popen(*popenargs, **kwargs)` through the `Popen` global.
fn new_popen(
    interp: &mut Interpreter,
    popenargs: Vec<Value>,
    kwargs: Vec<(String, Value)>,
) -> Result<Value> {
    let popen = global("Popen")?;
    call_owned(interp, popen, popenargs, kwargs)
}

/// `call(*popenargs, timeout=None, **kwargs)`.
pub(super) fn call_entry(interp: &mut Interpreter, call_args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&args::CALL, call_args)?;
    let timeout = b.or_none(0);
    let popenargs = std::mem::take(&mut b.var_pos);
    let kwargs = std::mem::take(&mut b.var_kw);
    let process = new_popen(interp, popenargs, kwargs)?;
    with_statement(
        interp,
        &process,
        |interp, p| match catch(interp, |interp| {
            method_kw(interp, p, "wait", &[], &[("timeout", timeout)])
        })? {
            Ok(rc) => Ok(rc),
            Err(caught) => {
                // Including KeyboardInterrupt, wait handled that.
                method(interp, p, "kill", &[])?;
                Err(caught.reraise())
            }
        },
        || Ok(Value::none()),
    )
}

/// `check_call(*popenargs, **kwargs)`.
pub(super) fn check_call(interp: &mut Interpreter, call_args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&args::CHECK_CALL, call_args)?;
    let popenargs = std::mem::take(&mut b.var_pos);
    let kwargs = Kwargs(std::mem::take(&mut b.var_kw));
    let call_fn = global("call")?;
    let retcode = call_owned(interp, call_fn, popenargs.clone(), kwargs.0.clone())?;
    if truthy(interp, &retcode)? {
        let mut cmd = kwargs.get("args");
        if cmd.is_none() {
            cmd = popenargs
                .first()
                .cloned()
                .ok_or_else(|| PyError::named("IndexError", "tuple index out of range"))?;
        }
        return Err(raise_global(
            interp,
            "CalledProcessError",
            vec![retcode, cmd],
            Vec::new(),
        ));
    }
    Ok(Value::int(0))
}

/// `check_output(*popenargs, timeout=None, **kwargs)`.
pub(super) fn check_output(
    interp: &mut Interpreter,
    call_args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&args::CHECK_OUTPUT, call_args)?;
    let timeout = b.or_none(0);
    let popenargs = std::mem::take(&mut b.var_pos);
    let mut kwargs = Kwargs(std::mem::take(&mut b.var_kw));
    for kw in ["stdout", "check"] {
        if kwargs.contains(kw) {
            return Err(value_error(format!(
                "{kw} argument not allowed, it will be overridden."
            )));
        }
    }
    if kwargs.contains("input") && kwargs.get("input").is_none() {
        // Explicitly passing input=None was previously equivalent to passing
        // an empty string.  That is maintained here for backwards
        // compatibility.
        let mut text_mode = false;
        for name in ["universal_newlines", "text", "encoding", "errors"] {
            let value = kwargs.get(name);
            if truthy(interp, &value)? {
                text_mode = true;
                break;
            }
        }
        let empty = if text_mode {
            Value::string("")
        } else {
            Value::bytes(Vec::new())
        };
        kwargs.set("input", empty);
    }
    let mut kw = vec![
        ("stdout".to_string(), global("PIPE")?),
        ("timeout".to_string(), timeout),
        ("check".to_string(), Value::bool_(true)),
    ];
    kw.extend(kwargs.0);
    let run = global("run")?;
    let completed = call_owned(interp, run, popenargs, kw)?;
    attr(interp, &completed, "stdout")
}

/// `a, b = value` for a pair.
fn unpack2(interp: &mut Interpreter, value: &Value) -> Result<(Value, Value)> {
    let items = to_vec(interp, value)?;
    match <[Value; 2]>::try_from(items) {
        Ok([a, b]) => Ok((a, b)),
        Err(items) if items.len() < 2 => Err(value_error(format!(
            "not enough values to unpack (expected 2, got {})",
            items.len()
        ))),
        Err(_) => Err(value_error("too many values to unpack (expected 2)")),
    }
}

/// `run(*popenargs, input=None, capture_output=False, timeout=None,
/// check=False, **kwargs)`.
pub(super) fn run(interp: &mut Interpreter, call_args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&args::RUN, call_args)?;
    let input = b.or_none(0);
    let capture_output = b.or(1, || Value::bool_(false));
    let timeout = b.or_none(2);
    let check = b.or(3, || Value::bool_(false));
    let popenargs = std::mem::take(&mut b.var_pos);
    let mut kwargs = Kwargs(std::mem::take(&mut b.var_kw));

    if !input.is_none() {
        if !kwargs.get("stdin").is_none() {
            return Err(value_error(
                "stdin and input arguments may not both be used.",
            ));
        }
        kwargs.set("stdin", global("PIPE")?);
    }
    if truthy(interp, &capture_output)? {
        if !kwargs.get("stdout").is_none() || !kwargs.get("stderr").is_none() {
            return Err(value_error(
                "stdout and stderr arguments may not be used with capture_output.",
            ));
        }
        kwargs.set("stdout", global("PIPE")?);
        kwargs.set("stderr", global("PIPE")?);
    }

    let process = new_popen(interp, popenargs, kwargs.0)?;
    // `retcode, stdout, stderr` once assigned (read after the `with` block
    // when `__exit__` suppressed an exception).
    let outcome: RefCell<Option<(Value, Value, Value)>> = RefCell::new(None);
    let completed = with_statement(
        interp,
        &process,
        |interp, process| {
            let communicated = catch(interp, |interp| {
                method_kw(
                    interp,
                    process,
                    "communicate",
                    std::slice::from_ref(&input),
                    &[("timeout", timeout.clone())],
                )
            })?;
            let pair = match communicated {
                Ok(pair) => pair,
                Err(caught) => {
                    let timeout_expired = global("TimeoutExpired")?;
                    if isinstance(interp, &caught.exc, &timeout_expired)? {
                        method(interp, process, "kill", &[])?;
                        if cfg!(windows) {
                            // Windows accumulates the output in a single
                            // blocking read() call run on child threads, with
                            // the timeout being done in a join() on those
                            // threads.  communicate() _after_ kill() is
                            // required to collect that and add it to the
                            // exception.
                            let pair = method(interp, process, "communicate", &[])?;
                            let (out, err) = unpack2(interp, &pair)?;
                            set_attr(interp, &caught.exc, "stdout", out)?;
                            set_attr(interp, &caught.exc, "stderr", err)?;
                        } else {
                            // POSIX _communicate already populated the output
                            // so far into the TimeoutExpired exception.
                            method(interp, process, "wait", &[])?;
                        }
                    } else {
                        // Including KeyboardInterrupt, communicate handled
                        // that.
                        method(interp, process, "kill", &[])?;
                    }
                    return Err(caught.reraise());
                }
            };
            let (stdout, stderr) = unpack2(interp, &pair)?;
            let retcode = method(interp, process, "poll", &[])?;
            *outcome.borrow_mut() = Some((retcode.clone(), stdout.clone(), stderr.clone()));
            if truthy(interp, &check)? && truthy(interp, &retcode)? {
                let cmd = attr(interp, process, "args")?;
                return Err(raise_global(
                    interp,
                    "CalledProcessError",
                    vec![retcode, cmd],
                    vec![
                        ("output".to_string(), stdout),
                        ("stderr".to_string(), stderr),
                    ],
                ));
            }
            Ok(true)
        },
        || Ok(false),
    )?;
    let _ = completed;
    let Some((retcode, stdout, stderr)) = outcome.into_inner() else {
        return Err(PyError::named(
            "UnboundLocalError",
            "cannot access local variable 'retcode' where it is not associated with a value",
        ));
    };
    let cmd = attr(interp, &process, "args")?;
    let completed_process = global("CompletedProcess")?;
    call(interp, completed_process, &[cmd, retcode, stdout, stderr])
}

/// `list2cmdline(seq)`: the MS C runtime command-line quoting of `seq`.
pub(super) fn list2cmdline(
    interp: &mut Interpreter,
    call_args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&args::LIST2CMDLINE, call_args)?;
    let seq = b.or_none(0);
    let iter = crate::interpreter::make_iterator(interp, &seq)?;
    let mut result = String::new();
    let mut first = true;
    while let Some(item) = next_item(interp, &iter)? {
        let arg = fsdecode(interp, &item)?;
        if !first {
            // Add a space to separate this argument from the others
            result.push(' ');
        }
        first = false;
        quote_arg(&text(&arg), &mut result);
    }
    Ok(Value::string(result))
}

fn push_backslashes(out: &mut String, n: usize) {
    out.extend(std::iter::repeat_n('\\', n));
}

/// One argument of `list2cmdline`.  The scan is byte-wise (every special
/// character is ASCII) and copies runs of other characters verbatim, so
/// arguments holding lone surrogates pass through unchanged.
pub(super) fn quote_arg(arg: &str, out: &mut String) {
    let bytes = arg.as_bytes();
    let needquote = bytes.is_empty() || bytes.iter().any(|&b| b == b' ' || b == b'\t');
    if needquote {
        out.push('"');
    }
    let mut backslashes = 0usize;
    let mut run_start = 0usize;
    for (i, &byte) in bytes.iter().enumerate() {
        match byte {
            b'\\' => {
                // Don't know if we need to double yet.
                out.push_str(&arg[run_start..i]);
                run_start = i + 1;
                backslashes += 1;
            }
            b'"' => {
                // Double backslashes.
                out.push_str(&arg[run_start..i]);
                run_start = i + 1;
                push_backslashes(out, backslashes * 2);
                backslashes = 0;
                out.push_str("\\\"");
            }
            _ => {
                // Normal char
                if backslashes > 0 {
                    push_backslashes(out, backslashes);
                    backslashes = 0;
                }
            }
        }
    }
    out.push_str(&arg[run_start..]);
    // Add remaining backslashes, if any.
    push_backslashes(out, backslashes);
    if needquote {
        push_backslashes(out, backslashes);
        out.push('"');
    }
}

/// `getstatusoutput(cmd, *, encoding=None, errors=None)`.
pub(super) fn getstatusoutput(
    interp: &mut Interpreter,
    call_args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&args::GETSTATUSOUTPUT, call_args)?;
    let cmd = b.or_none(0);
    let encoding = b.or_none(1);
    let errors = b.or_none(2);
    let check_output = global("check_output")?;
    let stdout_const = global("STDOUT")?;
    let called = catch(interp, |interp| {
        call_kw(
            interp,
            check_output,
            &[cmd],
            &[
                ("shell", Value::bool_(true)),
                ("text", Value::bool_(true)),
                ("stderr", stdout_const),
                ("encoding", encoding),
                ("errors", errors),
            ],
        )
    })?;
    let (data, exitcode) = match called {
        Ok(data) => (data, Value::int(0)),
        Err(caught) => {
            let called_process_error = global("CalledProcessError")?;
            if !isinstance(interp, &caught.exc, &called_process_error)? {
                return Err(caught.reraise());
            }
            let data = attr(interp, &caught.exc, "output")?;
            let exitcode = attr(interp, &caught.exc, "returncode")?;
            caught.handled();
            (data, exitcode)
        }
    };
    let data = strip_trailing_newline(interp, data)?;
    Ok(Value::tuple(vec![exitcode, data]))
}

/// `if data[-1:] == '\n': data = data[:-1]`.
fn strip_trailing_newline(interp: &mut Interpreter, data: Value) -> Result<Value> {
    if let Some(text) = data.as_str() {
        return Ok(match text.strip_suffix('\n') {
            Some(stripped) => Value::string(stripped),
            None => data,
        });
    }
    let last = crate::interpreter::make_slice_value(Some(Value::int(-1)), None, None);
    let tail = crate::builtin_modules::operator::getitem_value(interp, data.clone(), last)?;
    if super::support::py_eq(interp, &tail, &Value::string("\n"))? {
        let head = crate::interpreter::make_slice_value(None, Some(Value::int(-1)), None);
        return crate::builtin_modules::operator::getitem_value(interp, data, head);
    }
    Ok(data)
}

/// `getoutput(cmd, *, encoding=None, errors=None)`.
pub(super) fn getoutput(interp: &mut Interpreter, call_args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&args::GETOUTPUT, call_args)?;
    let cmd = b.or_none(0);
    let encoding = b.or_none(1);
    let errors = b.or_none(2);
    let getstatusoutput = global("getstatusoutput")?;
    let pair = call_kw(
        interp,
        getstatusoutput,
        &[cmd],
        &[("encoding", encoding), ("errors", errors)],
    )?;
    crate::builtin_modules::operator::getitem_value(interp, pair, Value::int(1))
}
