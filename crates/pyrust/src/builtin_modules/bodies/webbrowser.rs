// `webbrowser` module — 100% native Rust implementation (issues #3253, #3945).
//
// Full CPython 3.12.3 parity:
// - `Error(Exception)`
// - `BaseBrowser`, `GenericBrowser(BaseBrowser)`, `BackgroundBrowser(GenericBrowser)`
// - `UnixBrowser(BaseBrowser)`, `Mozilla(UnixBrowser)`, `Epiphany(UnixBrowser)`,
//   `Chrome(UnixBrowser)`, `Chromium = Chrome`, `Opera(UnixBrowser)`,
//   `Elinks(UnixBrowser)`, `Konqueror(BaseBrowser)`, `Edge(UnixBrowser)`
// - Platform-gated `WindowsDefault(BaseBrowser)` (Windows) and
//   `MacOSX(BaseBrowser)` / `MacOSXOSAScript(BaseBrowser)` (macOS)
// - `register`, `get`, `open`, `open_new`, `open_new_tab`, `_synthesize`,
//   `register_X_browsers`, `register_standard_browsers`, `main`
// - Live module state (`_lock`, `_browsers`, `_tryorder`, `_os_preferred_browser`)
//   and live Python stdlib calls (`subprocess`, `os`, `shutil`, `shlex`, `sys`,
//   `threading`, `warnings`, `copy`) so monkeypatching works identically to
//   CPython 3.12.3.
//
// Reference: CPython 3.12.3 `Lib/webbrowser.py`

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::ast::BinaryOp;
use crate::builtin_modules::bz2::support::{call, call_kw, compare, method, truthy};
use crate::builtin_modules::cli_support::{
    is_instance, print, print_file, str_of, sys_attr, sys_exit, text,
};
use crate::builtin_modules::operator::setitem_value;
use crate::builtin_modules::threading::support::{try_catch, with_cm};
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{PyBool, PyStr, PyValue, PyValueRef};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyDict, PyModule, Value, ValueKind};

const MODULE_DOC: &str = "Interfaces for launching and remotely controlling web browsers.";

// ── Module & runtime helpers ─────────────────────────────────────────────────

fn wb_module(interp: &mut Interpreter) -> Result<Value> {
    interp.load_module("webbrowser")
}

fn wb_dep(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let wb = wb_module(interp)?;
    if let Ok(val) = interp.get_attr(&wb, name) {
        return Ok(val);
    }
    interp.load_module(name)
}

fn wb_attr(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let wb = wb_module(interp)?;
    interp.get_attr(&wb, name)
}

fn wb_set_attr(interp: &mut Interpreter, name: &str, value: Value) -> Result<()> {
    let wb = wb_module(interp)?;
    interp.assign_attr(wb, name, value)
}

fn builtin_attr(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let builtins = interp.load_module("builtins")?;
    interp.get_attr(&builtins, name)
}

fn webbrowser_error(interp: &mut Interpreter, msg: &str) -> PyError {
    if let Ok(err_cls) = wb_attr(interp, "Error")
        && let ValueKind::PyClass(cls_rc) = err_cls.kind()
    {
        return PyError::class(Rc::clone(cls_rc), msg.to_string());
    }
    PyError::named("webbrowser.Error", msg.to_string())
}

fn audit_open(interp: &mut Interpreter, url: &Value) -> Result<()> {
    let sys_mod = wb_dep(interp, "sys")?;
    if let Ok(audit_fn) = interp.get_attr(&sys_mod, "audit") {
        call(
            interp,
            audit_fn,
            &[Value::string("webbrowser.open"), url.clone()],
        )?;
    }
    Ok(())
}

fn sys_platform(interp: &mut Interpreter) -> Result<String> {
    let sys_mod = wb_dep(interp, "sys")?;
    let plat = interp.get_attr(&sys_mod, "platform")?;
    str_of(interp, &plat)
}

fn os_basename(interp: &mut Interpreter, path: &Value) -> Result<Value> {
    let os_mod = wb_dep(interp, "os")?;
    let path_mod = interp.get_attr(&os_mod, "path")?;
    method(interp, &path_mod, "basename", std::slice::from_ref(path))
}

fn os_path_join(interp: &mut Interpreter, parts: &[Value]) -> Result<Value> {
    let os_mod = wb_dep(interp, "os")?;
    let path_mod = interp.get_attr(&os_mod, "path")?;
    method(interp, &path_mod, "join", parts)
}

fn shutil_which(interp: &mut Interpreter, cmd: &Value) -> Result<bool> {
    let shutil_mod = wb_dep(interp, "shutil")?;
    let res = method(interp, &shutil_mod, "which", std::slice::from_ref(cmd))?;
    truthy(interp, &res)
}

fn with_wb_lock<T>(
    interp: &mut Interpreter,
    body: impl FnOnce(&mut Interpreter) -> Result<T>,
) -> Result<T> {
    if let Ok(lock) = wb_attr(interp, "_lock")
        && !lock.is_none()
    {
        if let Some(res) = with_cm(interp, &lock, body)? {
            return Ok(res);
        }
        return Err(PyError::runtime(
            "webbrowser._lock suppressed an exception".to_string(),
        ));
    }
    body(interp)
}

fn ensure_tryorder_locked(interp: &mut Interpreter) -> Result<()> {
    if wb_attr(interp, "_tryorder")?.is_none() {
        let reg_fn = wb_attr(interp, "register_standard_browsers")?;
        call(interp, reg_fn, &[])?;
    }
    Ok(())
}

fn ensure_tryorder(interp: &mut Interpreter) -> Result<()> {
    if wb_attr(interp, "_tryorder")?.is_none() {
        with_wb_lock(interp, ensure_tryorder_locked)?;
    }
    Ok(())
}

fn slice_from(interp: &mut Interpreter, target: &Value, start: i64) -> Result<Value> {
    let slice_fn = builtin_attr(interp, "slice")?;
    let slice_obj = call(interp, slice_fn, &[Value::int(start), Value::none()])?;
    interp.eval_index(target, slice_obj)
}

fn replace_str(interp: &mut Interpreter, s: &Value, old: &str, new: &Value) -> Result<Value> {
    method(interp, s, "replace", &[Value::string(old), new.clone()])
}

fn build_cmdline(interp: &mut Interpreter, self_val: &Value, url: &Value) -> Result<Value> {
    let name = interp.get_attr(self_val, "name")?;
    let args_val = interp.get_attr(self_val, "args")?;
    let arg_items = interp.collect_iterable(&args_val)?;
    let mut cmdline = Vec::with_capacity(arg_items.len() + 1);
    cmdline.push(name);
    for arg in arg_items {
        cmdline.push(replace_str(interp, &arg, "%s", url)?);
    }
    Ok(Value::list(cmdline))
}

fn is_os_error(interp: &mut Interpreter, exc: &Value) -> Result<bool> {
    let oserror_cls = builtin_attr(interp, "OSError")?;
    is_instance(interp, exc, &oserror_cls)
}

fn popen_call(interp: &mut Interpreter, cmdline: Value, kwargs: &[(&str, Value)]) -> Result<Value> {
    let sub_mod = wb_dep(interp, "subprocess")?;
    let popen_cls = interp.get_attr(&sub_mod, "Popen")?;
    call_kw(interp, popen_cls, &[cmdline], kwargs)
}

fn register_call(
    interp: &mut Interpreter,
    name: Value,
    klass: Value,
    instance: Option<Value>,
    preferred: Option<bool>,
) -> Result<()> {
    let reg_fn = wb_attr(interp, "register")?;
    let mut pos = vec![name, klass];
    if let Some(inst) = instance {
        pos.push(inst);
    }
    if let Some(pref) = preferred {
        call_kw(interp, reg_fn, &pos, &[("preferred", Value::bool_(pref))])?;
    } else {
        call(interp, reg_fn, &pos)?;
    }
    Ok(())
}

fn make_browser(interp: &mut Interpreter, class_name: &str, arg: Value) -> Result<Value> {
    let cls = wb_attr(interp, class_name)?;
    call(interp, cls, &[arg])
}

#[cfg(target_os = "macos")]
fn warn_deprecated(interp: &mut Interpreter, msg: &str) -> Result<()> {
    let warnings_mod = wb_dep(interp, "warnings")?;
    let warn_fn = interp.get_attr(&warnings_mod, "warn")?;
    let dep_cls = builtin_attr(interp, "DeprecationWarning")?;
    call_kw(
        interp,
        warn_fn,
        &[Value::string(msg), dep_cls],
        &[("stacklevel", Value::int(2))],
    )?;
    Ok(())
}

#[cfg(target_os = "macos")]
fn class_name_of(interp: &mut Interpreter, self_val: &Value) -> Result<String> {
    let cls = interp.get_attr(self_val, "__class__")?;
    let name = interp.get_attr(&cls, "__name__")?;
    str_of(interp, &name)
}

// ── Browser class method implementations ─────────────────────────────────────

fn generic_browser_init(interp: &mut Interpreter, self_val: &Value, name: Value) -> Result<Value> {
    let str_cls = builtin_attr(interp, "str")?;
    let (cmd_name, args_val) = if is_instance(interp, &name, &str_cls)? {
        (name, Value::list(vec![Value::string("%s")]))
    } else {
        let first = interp.eval_index(&name, Value::int(0))?;
        let rest = slice_from(interp, &name, 1)?;
        (first, rest)
    };
    let base = os_basename(interp, &cmd_name)?;
    interp.assign_attr(self_val.clone(), "name", cmd_name)?;
    interp.assign_attr(self_val.clone(), "args", args_val)?;
    interp.assign_attr(self_val.clone(), "basename", base)?;
    Ok(Value::none())
}

fn generic_browser_open(interp: &mut Interpreter, self_val: &Value, url: &Value) -> Result<Value> {
    audit_open(interp, url)?;
    let cmdline = build_cmdline(interp, self_val, url)?;
    let is_win = sys_platform(interp)?.starts_with("win");

    match try_catch(interp, |interp| {
        let p = if is_win {
            popen_call(interp, cmdline, &[])?
        } else {
            popen_call(interp, cmdline, &[("close_fds", Value::bool_(true))])?
        };
        let rc = method(interp, &p, "wait", &[])?;
        Ok(Value::bool_(!truthy(interp, &rc)?))
    })? {
        Ok(res) => Ok(res),
        Err(caught) => {
            if is_os_error(interp, &caught.exc)? {
                caught.leave();
                return Ok(Value::bool_(false));
            }
            Err(caught.reraise())
        }
    }
}

fn background_browser_open(
    interp: &mut Interpreter,
    self_val: &Value,
    url: &Value,
) -> Result<Value> {
    let cmdline = build_cmdline(interp, self_val, url)?;
    audit_open(interp, url)?;
    let is_win = sys_platform(interp)?.starts_with("win");

    match try_catch(interp, |interp| {
        let p = if is_win {
            popen_call(interp, cmdline, &[])?
        } else {
            popen_call(
                interp,
                cmdline,
                &[
                    ("close_fds", Value::bool_(true)),
                    ("start_new_session", Value::bool_(true)),
                ],
            )?
        };
        let polled = method(interp, &p, "poll", &[])?;
        Ok(Value::bool_(polled.is_none()))
    })? {
        Ok(res) => Ok(res),
        Err(caught) => {
            if is_os_error(interp, &caught.exc)? {
                caught.leave();
                return Ok(Value::bool_(false));
            }
            Err(caught.reraise())
        }
    }
}

fn unix_browser_invoke(
    interp: &mut Interpreter,
    self_val: &Value,
    args: Value,
    remote: Value,
    autoraise: Value,
) -> Result<Value> {
    let is_remote = truthy(interp, &remote)?;
    let raise_opts = interp.get_attr(self_val, "raise_opts")?;
    let mut raise_opt: Vec<Value> = Vec::new();
    if is_remote && truthy(interp, &raise_opts)? {
        let int_fn = builtin_attr(interp, "int")?;
        let idx = call(interp, int_fn, &[autoraise])?;
        let opt = interp.eval_index(&raise_opts, idx)?;
        if truthy(interp, &opt)? {
            raise_opt.push(opt);
        }
    }

    let name = interp.get_attr(self_val, "name")?;
    let arg_items = interp.collect_iterable(&args)?;
    let mut cmdline = Vec::with_capacity(1 + raise_opt.len() + arg_items.len());
    cmdline.push(name);
    cmdline.extend(raise_opt);
    cmdline.extend(arg_items);
    let cmdline_val = Value::list(cmdline);

    let background_val = interp.get_attr(self_val, "background")?;
    let is_background = truthy(interp, &background_val)?;
    let sub_mod = wb_dep(interp, "subprocess")?;
    let inout = if is_remote || is_background {
        interp.get_attr(&sub_mod, "DEVNULL")?
    } else {
        Value::none()
    };

    let redirect_stdout = interp.get_attr(self_val, "redirect_stdout")?;
    let stdout_val = if truthy(interp, &redirect_stdout)? && truthy(interp, &inout)? {
        inout.clone()
    } else {
        Value::none()
    };

    let p = popen_call(
        interp,
        cmdline_val,
        &[
            ("close_fds", Value::bool_(true)),
            ("stdin", inout.clone()),
            ("stdout", stdout_val),
            ("stderr", inout),
            ("start_new_session", Value::bool_(true)),
        ],
    )?;

    if is_remote {
        let timeout_exc = interp.get_attr(&sub_mod, "TimeoutExpired")?;
        match try_catch(interp, |interp| {
            let rc = method(interp, &p, "wait", &[Value::int(5)])?;
            Ok(Value::bool_(!truthy(interp, &rc)?))
        })? {
            Ok(res) => Ok(res),
            Err(caught) => {
                if is_instance(interp, &caught.exc, &timeout_exc)? {
                    caught.leave();
                    return Ok(Value::bool_(true));
                }
                Err(caught.reraise())
            }
        }
    } else if is_background {
        let polled = method(interp, &p, "poll", &[])?;
        Ok(Value::bool_(polled.is_none()))
    } else {
        let rc = method(interp, &p, "wait", &[])?;
        Ok(Value::bool_(!truthy(interp, &rc)?))
    }
}

fn unix_browser_open(
    interp: &mut Interpreter,
    self_val: &Value,
    url: &Value,
    new: &Value,
    autoraise: &Value,
) -> Result<Value> {
    audit_open(interp, url)?;
    let action = if compare(interp, new, BinaryOp::Eq, &Value::int(0))? {
        interp.get_attr(self_val, "remote_action")?
    } else if compare(interp, new, BinaryOp::Eq, &Value::int(1))? {
        interp.get_attr(self_val, "remote_action_newwin")?
    } else if compare(interp, new, BinaryOp::Eq, &Value::int(2))? {
        let newtab = interp.get_attr(self_val, "remote_action_newtab")?;
        if newtab.is_none() {
            interp.get_attr(self_val, "remote_action_newwin")?
        } else {
            newtab
        }
    } else {
        let new_str = str_of(interp, new)?;
        return Err(webbrowser_error(
            interp,
            &format!("Bad 'new' parameter to open(); expected 0, 1, or 2, got {new_str}"),
        ));
    };

    let remote_args = interp.get_attr(self_val, "remote_args")?;
    let remote_items = interp.collect_iterable(&remote_args)?;
    let mut args = Vec::with_capacity(remote_items.len());
    for arg in remote_items {
        let step1 = replace_str(interp, &arg, "%s", url)?;
        let step2 = replace_str(interp, &step1, "%action", &action)?;
        if truthy(interp, &step2)? {
            args.push(step2);
        }
    }

    let success = method(
        interp,
        self_val,
        "_invoke",
        &[
            Value::list(args),
            Value::bool_(true),
            autoraise.clone(),
            url.clone(),
        ],
    )?;
    if !truthy(interp, &success)? {
        let self_args = interp.get_attr(self_val, "args")?;
        let arg_items = interp.collect_iterable(&self_args)?;
        let mut direct_args = Vec::with_capacity(arg_items.len());
        for arg in arg_items {
            direct_args.push(replace_str(interp, &arg, "%s", url)?);
        }
        method(
            interp,
            self_val,
            "_invoke",
            &[
                Value::list(direct_args),
                Value::bool_(false),
                Value::bool_(false),
            ],
        )
    } else {
        Ok(Value::bool_(true))
    }
}

fn konqueror_open(interp: &mut Interpreter, url: &Value, new: &Value) -> Result<Value> {
    audit_open(interp, url)?;
    let action = if compare(interp, new, BinaryOp::Eq, &Value::int(2))? {
        "newTab"
    } else {
        "openURL"
    };

    let sub_mod = wb_dep(interp, "subprocess")?;
    let devnull = interp.get_attr(&sub_mod, "DEVNULL")?;

    // Stage 1: kfmclient
    let p1 = match try_catch(interp, |interp| {
        popen_call(
            interp,
            Value::list(vec![
                Value::string("kfmclient"),
                Value::string(action),
                url.clone(),
            ]),
            &[
                ("close_fds", Value::bool_(true)),
                ("stdin", devnull.clone()),
                ("stdout", devnull.clone()),
                ("stderr", devnull.clone()),
            ],
        )
    })? {
        Ok(p) => Some(p),
        Err(caught) => {
            if is_os_error(interp, &caught.exc)? {
                caught.leave();
                None
            } else {
                return Err(caught.reraise());
            }
        }
    };
    if let Some(p) = p1 {
        method(interp, &p, "wait", &[])?;
        return Ok(Value::bool_(true));
    }

    // Stage 2: konqueror --silent
    let p2 = match try_catch(interp, |interp| {
        popen_call(
            interp,
            Value::list(vec![
                Value::string("konqueror"),
                Value::string("--silent"),
                url.clone(),
            ]),
            &[
                ("close_fds", Value::bool_(true)),
                ("stdin", devnull.clone()),
                ("stdout", devnull.clone()),
                ("stderr", devnull.clone()),
                ("start_new_session", Value::bool_(true)),
            ],
        )
    })? {
        Ok(p) => Some(p),
        Err(caught) => {
            if is_os_error(interp, &caught.exc)? {
                caught.leave();
                None
            } else {
                return Err(caught.reraise());
            }
        }
    };
    if let Some(p) = p2
        && method(interp, &p, "poll", &[])?.is_none()
    {
        return Ok(Value::bool_(true));
    }

    // Stage 3: kfm -d
    let p3 = match try_catch(interp, |interp| {
        popen_call(
            interp,
            Value::list(vec![Value::string("kfm"), Value::string("-d"), url.clone()]),
            &[
                ("close_fds", Value::bool_(true)),
                ("stdin", devnull.clone()),
                ("stdout", devnull.clone()),
                ("stderr", devnull),
                ("start_new_session", Value::bool_(true)),
            ],
        )
    })? {
        Ok(p) => p,
        Err(caught) => {
            if is_os_error(interp, &caught.exc)? {
                caught.leave();
                return Ok(Value::bool_(false));
            }
            return Err(caught.reraise());
        }
    };
    Ok(Value::bool_(method(interp, &p3, "poll", &[])?.is_none()))
}

#[cfg(windows)]
fn windows_default_open(interp: &mut Interpreter, url: &Value) -> Result<Value> {
    audit_open(interp, url)?;
    match try_catch(interp, |interp| {
        let os_mod = wb_dep(interp, "os")?;
        method(interp, &os_mod, "startfile", std::slice::from_ref(url))
    })? {
        Ok(_) => Ok(Value::bool_(true)),
        Err(caught) => {
            if is_os_error(interp, &caught.exc)? {
                caught.leave();
                return Ok(Value::bool_(false));
            }
            Err(caught.reraise())
        }
    }
}

#[cfg(target_os = "macos")]
fn run_osascript(interp: &mut Interpreter, script: &str) -> Result<Value> {
    let os_mod = wb_dep(interp, "os")?;
    let osapipe = method(
        interp,
        &os_mod,
        "popen",
        &[Value::string("osascript"), Value::string("w")],
    )?;
    if osapipe.is_none() {
        return Ok(Value::bool_(false));
    }
    method(interp, &osapipe, "write", &[Value::string(script)])?;
    let rc = method(interp, &osapipe, "close", &[])?;
    Ok(Value::bool_(!truthy(interp, &rc)?))
}

#[cfg(target_os = "macos")]
fn macosx_open(
    interp: &mut Interpreter,
    self_val: &Value,
    url: &Value,
    new: &Value,
) -> Result<Value> {
    audit_open(interp, url)?;
    let mut url_str = str_of(interp, url)?;
    if url_str.contains('\'') {
        return Err(PyError::named("AssertionError", ""));
    }
    if !url_str.contains(':') {
        url_str = format!("file:{url_str}");
    }
    let new_i: i64 = if truthy(interp, new)? { 1 } else { 0 };
    let name_val = interp.get_attr(self_val, "name")?;
    let name_str = str_of(interp, &name_val)?;
    let escaped = url_str.replace('"', "%22");
    let script = if name_str == "default" {
        format!("open location \"{escaped}\"")
    } else {
        let to_window = if name_str == "OmniWeb" {
            String::new()
        } else {
            format!("toWindow {}", new_i - 1)
        };
        let cmd = format!("OpenURL \"{escaped}\"");
        format!(
            "tell application \"{name_str}\"\n                                activate\n                                {cmd} {to_window}\n                            end tell"
        )
    };
    run_osascript(interp, &script)
}

#[cfg(target_os = "macos")]
fn macosx_osa_open(interp: &mut Interpreter, self_val: &Value, url: &Value) -> Result<Value> {
    audit_open(interp, url)?;
    let name_val = interp.get_attr(self_val, "name")?;
    let name_str = str_of(interp, &name_val)?;
    let url_str = str_of(interp, url)?;
    let escaped = url_str.replace('"', "%22");
    let script = if name_str == "default" {
        format!("open location \"{escaped}\"")
    } else {
        format!(
            "\n                   tell application \"{name_str}\"\n                       activate\n                       open location \"{escaped}\"\n                   end\n                   "
        )
    };
    run_osascript(interp, &script)
}

// ── Registry & standard browser discovery ────────────────────────────────────

fn register_impl(
    interp: &mut Interpreter,
    name: Value,
    klass: Value,
    instance: Value,
    preferred: bool,
) -> Result<Value> {
    with_wb_lock(interp, |interp| {
        ensure_tryorder_locked(interp)?;
        let browsers = wb_attr(interp, "_browsers")?;
        let tryorder = wb_attr(interp, "_tryorder")?;
        let lower = method(interp, &name, "lower", &[])?;
        setitem_value(interp, browsers, lower, Value::list(vec![klass, instance]))?;

        let os_pref = wb_attr(interp, "_os_preferred_browser").unwrap_or_else(|_| Value::none());
        let is_pref = if preferred {
            true
        } else if truthy(interp, &os_pref)? {
            compare(interp, &name, BinaryOp::In, &os_pref)?
        } else {
            false
        };

        if is_pref {
            method(interp, &tryorder, "insert", &[Value::int(0), name])?;
        } else {
            method(interp, &tryorder, "append", &[name])?;
        }
        Ok(Value::none())
    })
}

fn synthesize_impl(interp: &mut Interpreter, browser: Value, preferred: bool) -> Result<Value> {
    let parts = method(interp, &browser, "split", &[])?;
    let cmd = interp.eval_index(&parts, Value::int(0))?;
    if !shutil_which(interp, &cmd)? {
        return Ok(Value::list(vec![Value::none(), Value::none()]));
    }
    let name = os_basename(interp, &cmd)?;
    let name_lower = method(interp, &name, "lower", &[])?;
    let browsers = wb_attr(interp, "_browsers")?;
    let key_error_cls = builtin_attr(interp, "KeyError")?;
    let command = match try_catch(interp, |interp| {
        interp.eval_index(&browsers, name_lower.clone())
    })? {
        Ok(val) => val,
        Err(caught) => {
            if is_instance(interp, &caught.exc, &key_error_cls)? {
                caught.leave();
                return Ok(Value::list(vec![Value::none(), Value::none()]));
            }
            return Err(caught.reraise());
        }
    };
    let controller = interp.eval_index(&command, Value::int(1))?;
    if truthy(interp, &controller)? {
        let ctrl_basename = interp.get_attr(&controller, "basename")?;
        if compare(interp, &name_lower, BinaryOp::Eq, &ctrl_basename)? {
            let copy_mod = interp.load_module("copy")?;
            let copied = method(interp, &copy_mod, "copy", &[controller])?;
            interp.assign_attr(copied.clone(), "name", browser.clone())?;
            let new_base = os_basename(interp, &browser)?;
            interp.assign_attr(copied.clone(), "basename", new_base)?;
            register_call(
                interp,
                browser,
                Value::none(),
                Some(copied.clone()),
                Some(preferred),
            )?;
            return Ok(Value::list(vec![Value::none(), copied]));
        }
    }
    Ok(Value::list(vec![Value::none(), Value::none()]))
}

fn get_impl(interp: &mut Interpreter, using: Value) -> Result<Value> {
    ensure_tryorder(interp)?;
    let alternatives = if !using.is_none() {
        vec![using]
    } else {
        let tryorder = wb_attr(interp, "_tryorder")?;
        interp.collect_iterable(&tryorder)?
    };

    let key_error_cls = builtin_attr(interp, "KeyError")?;
    for browser in alternatives {
        if compare(interp, &Value::string("%s"), BinaryOp::In, &browser)? {
            let shlex_mod = wb_dep(interp, "shlex")?;
            let split_val = method(interp, &shlex_mod, "split", &[browser])?;
            let parts = interp.collect_iterable(&split_val)?;
            let is_bg = parts.last().is_some_and(|last| last.as_str() == Some("&"));
            if is_bg {
                let cmd_list = Value::list(parts[..parts.len() - 1].to_vec());
                return make_browser(interp, "BackgroundBrowser", cmd_list);
            }
            return make_browser(interp, "GenericBrowser", Value::list(parts));
        }

        let browsers = wb_attr(interp, "_browsers")?;
        let lower = method(interp, &browser, "lower", &[])?;
        let command = match try_catch(interp, |interp| interp.eval_index(&browsers, lower))? {
            Ok(val) => val,
            Err(caught) => {
                if is_instance(interp, &caught.exc, &key_error_cls)? {
                    caught.leave();
                    let synth_fn = wb_attr(interp, "_synthesize")?;
                    call(interp, synth_fn, &[browser])?
                } else {
                    return Err(caught.reraise());
                }
            }
        };

        let cmd_inst = interp.eval_index(&command, Value::int(1))?;
        if !cmd_inst.is_none() {
            return Ok(cmd_inst);
        }
        let cmd_cls = interp.eval_index(&command, Value::int(0))?;
        if !cmd_cls.is_none() {
            return call(interp, cmd_cls, &[]);
        }
    }

    Err(webbrowser_error(
        interp,
        "could not locate runnable browser",
    ))
}

fn open_impl(interp: &mut Interpreter, url: Value, new: Value, autoraise: Value) -> Result<Value> {
    ensure_tryorder(interp)?;
    let tryorder = wb_attr(interp, "_tryorder")?;
    let order = interp.collect_iterable(&tryorder)?;
    let get_fn = wb_attr(interp, "get")?;
    for name in order {
        let browser = call(interp, get_fn.clone(), &[name])?;
        let opened = method(
            interp,
            &browser,
            "open",
            &[url.clone(), new.clone(), autoraise.clone()],
        )?;
        if truthy(interp, &opened)? {
            return Ok(Value::bool_(true));
        }
    }
    Ok(Value::bool_(false))
}

fn register_x_browsers_impl(interp: &mut Interpreter) -> Result<Value> {
    let os_mod = wb_dep(interp, "os")?;
    let environ = interp.get_attr(&os_mod, "environ")?;

    if shutil_which(interp, &Value::string("xdg-open"))? {
        let inst = make_browser(interp, "BackgroundBrowser", Value::string("xdg-open"))?;
        register_call(
            interp,
            Value::string("xdg-open"),
            Value::none(),
            Some(inst),
            None,
        )?;
    }

    if shutil_which(interp, &Value::string("gio"))? {
        let cmd = Value::list(vec![
            Value::string("gio"),
            Value::string("open"),
            Value::string("--"),
            Value::string("%s"),
        ]);
        let inst = make_browser(interp, "BackgroundBrowser", cmd)?;
        register_call(
            interp,
            Value::string("gio"),
            Value::none(),
            Some(inst),
            None,
        )?;
    }

    if compare(
        interp,
        &Value::string("GNOME_DESKTOP_SESSION_ID"),
        BinaryOp::In,
        &environ,
    )? && shutil_which(interp, &Value::string("gvfs-open"))?
    {
        let inst = make_browser(interp, "BackgroundBrowser", Value::string("gvfs-open"))?;
        register_call(
            interp,
            Value::string("gvfs-open"),
            Value::none(),
            Some(inst),
            None,
        )?;
    }

    if compare(
        interp,
        &Value::string("KDE_FULL_SESSION"),
        BinaryOp::In,
        &environ,
    )? && shutil_which(interp, &Value::string("kfmclient"))?
    {
        let konq_cls = wb_attr(interp, "Konqueror")?;
        let inst = call(interp, konq_cls.clone(), &[Value::string("kfmclient")])?;
        register_call(
            interp,
            Value::string("kfmclient"),
            konq_cls,
            Some(inst),
            None,
        )?;
    }

    if shutil_which(interp, &Value::string("x-www-browser"))? {
        let inst = make_browser(interp, "BackgroundBrowser", Value::string("x-www-browser"))?;
        register_call(
            interp,
            Value::string("x-www-browser"),
            Value::none(),
            Some(inst),
            None,
        )?;
    }

    for browser in [
        "firefox",
        "iceweasel",
        "seamonkey",
        "mozilla-firefox",
        "mozilla",
    ] {
        let b_val = Value::string(browser);
        if shutil_which(interp, &b_val)? {
            let inst = make_browser(interp, "Mozilla", b_val.clone())?;
            register_call(interp, b_val, Value::none(), Some(inst), None)?;
        }
    }

    if shutil_which(interp, &Value::string("kfm"))? {
        let konq_cls = wb_attr(interp, "Konqueror")?;
        let inst = call(interp, konq_cls.clone(), &[Value::string("kfm")])?;
        register_call(interp, Value::string("kfm"), konq_cls, Some(inst), None)?;
    } else if shutil_which(interp, &Value::string("konqueror"))? {
        let konq_cls = wb_attr(interp, "Konqueror")?;
        let inst = call(interp, konq_cls.clone(), &[Value::string("konqueror")])?;
        register_call(
            interp,
            Value::string("konqueror"),
            konq_cls,
            Some(inst),
            None,
        )?;
    }

    if shutil_which(interp, &Value::string("epiphany"))? {
        let inst = make_browser(interp, "Epiphany", Value::string("epiphany"))?;
        register_call(
            interp,
            Value::string("epiphany"),
            Value::none(),
            Some(inst),
            None,
        )?;
    }

    for browser in ["google-chrome", "chrome", "chromium", "chromium-browser"] {
        let b_val = Value::string(browser);
        if shutil_which(interp, &b_val)? {
            let inst = make_browser(interp, "Chrome", b_val.clone())?;
            register_call(interp, b_val, Value::none(), Some(inst), None)?;
        }
    }

    if shutil_which(interp, &Value::string("opera"))? {
        let inst = make_browser(interp, "Opera", Value::string("opera"))?;
        register_call(
            interp,
            Value::string("opera"),
            Value::none(),
            Some(inst),
            None,
        )?;
    }

    if shutil_which(interp, &Value::string("microsoft-edge"))? {
        let inst = make_browser(interp, "Edge", Value::string("microsoft-edge"))?;
        register_call(
            interp,
            Value::string("microsoft-edge"),
            Value::none(),
            Some(inst),
            None,
        )?;
    }

    Ok(Value::none())
}

fn register_standard_browsers_impl(interp: &mut Interpreter) -> Result<Value> {
    wb_set_attr(interp, "_tryorder", Value::list(Vec::new()))?;

    let platform = sys_platform(interp)?;
    let os_mod = wb_dep(interp, "os")?;
    let environ = interp.get_attr(&os_mod, "environ")?;

    if platform == "darwin" {
        for (name, arg) in [
            ("MacOSX", "default"),
            ("chrome", "chrome"),
            ("firefox", "firefox"),
            ("safari", "safari"),
        ] {
            let inst = make_browser(interp, "MacOSXOSAScript", Value::string(arg))?;
            register_call(interp, Value::string(name), Value::none(), Some(inst), None)?;
        }
    }

    if platform == "serenityos" {
        let inst = make_browser(interp, "BackgroundBrowser", Value::string("Browser"))?;
        register_call(
            interp,
            Value::string("Browser"),
            Value::none(),
            Some(inst),
            None,
        )?;
    }

    if platform.starts_with("win") {
        let win_default_cls = wb_attr(interp, "WindowsDefault")?;
        register_call(
            interp,
            Value::string("windows-default"),
            win_default_cls,
            None,
            None,
        )?;

        let pf86 = method(
            interp,
            &environ,
            "get",
            &[
                Value::string("PROGRAMFILES(x86)"),
                Value::string("C:\\Program Files (x86)"),
            ],
        )?;
        let edge64 = os_path_join(
            interp,
            &[
                pf86,
                Value::string("Microsoft\\Edge\\Application\\msedge.exe"),
            ],
        )?;
        let pf = method(
            interp,
            &environ,
            "get",
            &[
                Value::string("PROGRAMFILES"),
                Value::string("C:\\Program Files"),
            ],
        )?;
        let edge32 = os_path_join(
            interp,
            &[
                pf,
                Value::string("Microsoft\\Edge\\Application\\msedge.exe"),
            ],
        )?;

        let candidates = [
            Value::string("firefox"),
            Value::string("seamonkey"),
            Value::string("mozilla"),
            Value::string("chrome"),
            Value::string("opera"),
            edge64,
            edge32,
        ];
        for browser in candidates {
            if shutil_which(interp, &browser)? {
                let inst = make_browser(interp, "BackgroundBrowser", browser.clone())?;
                register_call(interp, browser, Value::none(), Some(inst), None)?;
            }
        }
        if shutil_which(interp, &Value::string("MicrosoftEdge.exe"))? {
            let inst = make_browser(interp, "Edge", Value::string("MicrosoftEdge.exe"))?;
            register_call(
                interp,
                Value::string("microsoft-edge"),
                Value::none(),
                Some(inst),
                None,
            )?;
        }
    } else {
        let display_val = method(interp, &environ, "get", &[Value::string("DISPLAY")])?;
        let wayland_val = method(interp, &environ, "get", &[Value::string("WAYLAND_DISPLAY")])?;
        let has_display = truthy(interp, &display_val)? || truthy(interp, &wayland_val)?;
        if has_display {
            let sub_mod = wb_dep(interp, "subprocess")?;
            let devnull = interp.get_attr(&sub_mod, "DEVNULL")?;
            let check_output = interp.get_attr(&sub_mod, "check_output")?;
            let cmd = Value::list(vec![
                Value::string("xdg-settings"),
                Value::string("get"),
                Value::string("default-web-browser"),
            ]);
            let fnf_cls = builtin_attr(interp, "FileNotFoundError")?;
            let cpe_cls = interp.get_attr(&sub_mod, "CalledProcessError")?;
            let perm_cls = builtin_attr(interp, "PermissionError")?;
            let notdir_cls = builtin_attr(interp, "NotADirectoryError")?;

            match try_catch(interp, |interp| {
                let raw = call_kw(interp, check_output, &[cmd], &[("stderr", devnull)])?;
                let decoded = method(interp, &raw, "decode", &[])?;
                method(interp, &decoded, "strip", &[])
            })? {
                Ok(result) => {
                    wb_set_attr(interp, "_os_preferred_browser", result)?;
                }
                Err(caught) => {
                    let expected = is_instance(interp, &caught.exc, &fnf_cls)?
                        || is_instance(interp, &caught.exc, &cpe_cls)?
                        || is_instance(interp, &caught.exc, &perm_cls)?
                        || is_instance(interp, &caught.exc, &notdir_cls)?;
                    if expected {
                        caught.leave();
                    } else {
                        return Err(caught.reraise());
                    }
                }
            }

            let reg_x = wb_attr(interp, "register_X_browsers")?;
            call(interp, reg_x, &[])?;
        }

        let term_val = method(interp, &environ, "get", &[Value::string("TERM")])?;
        let has_term = truthy(interp, &term_val)?;
        if has_term {
            for browser in ["www-browser", "links"] {
                let b_val = Value::string(browser);
                if shutil_which(interp, &b_val)? {
                    let inst = make_browser(interp, "GenericBrowser", b_val.clone())?;
                    register_call(interp, b_val, Value::none(), Some(inst), None)?;
                }
            }
            if shutil_which(interp, &Value::string("elinks"))? {
                let inst = make_browser(interp, "Elinks", Value::string("elinks"))?;
                register_call(
                    interp,
                    Value::string("elinks"),
                    Value::none(),
                    Some(inst),
                    None,
                )?;
            }
            for browser in ["lynx", "w3m"] {
                let b_val = Value::string(browser);
                if shutil_which(interp, &b_val)? {
                    let inst = make_browser(interp, "GenericBrowser", b_val.clone())?;
                    register_call(interp, b_val, Value::none(), Some(inst), None)?;
                }
            }
        }
    }

    if compare(interp, &Value::string("BROWSER"), BinaryOp::In, &environ)? {
        let browser_env = interp.eval_index(&environ, Value::string("BROWSER"))?;
        let pathsep = interp.get_attr(&os_mod, "pathsep")?;
        let choices_val = method(interp, &browser_env, "split", &[pathsep])?;
        let mut choices = interp.collect_iterable(&choices_val)?;
        choices.reverse();

        let synth_fn = wb_attr(interp, "_synthesize")?;
        for cmdline in choices {
            if !compare(interp, &cmdline, BinaryOp::Eq, &Value::string(""))? {
                let cmd = call_kw(
                    interp,
                    synth_fn.clone(),
                    std::slice::from_ref(&cmdline),
                    &[("preferred", Value::bool_(true))],
                )?;
                let cmd1 = interp.eval_index(&cmd, Value::int(1))?;
                if cmd1.is_none() {
                    let inst = make_browser(interp, "GenericBrowser", cmdline.clone())?;
                    register_call(interp, cmdline, Value::none(), Some(inst), Some(true))?;
                }
            }
        }
    }

    Ok(Value::none())
}

// ── CLI entrypoint (`python -m webbrowser`) ──────────────────────────────────

fn webbrowser_main(interp: &mut Interpreter) -> Result<Value> {
    let argv_val = sys_attr(interp, "argv")?;
    let argv = interp.collect_iterable(&argv_val)?;
    let prog = argv
        .first()
        .map(|v| str_of(interp, v))
        .transpose()?
        .unwrap_or_else(|| "webbrowser.py".to_string());
    let usage = format!(
        "Usage: {prog} [-n | -t | -h] url\n    \
         -n: open new window\n    \
         -t: open new tab\n    \
         -h, --help: show help"
    );

    let getopt_mod = interp.load_module("getopt")?;
    let getopt_fn = interp.get_attr(&getopt_mod, "getopt")?;
    let getopt_err = interp.get_attr(&getopt_mod, "error")?;
    let cli_args = Value::list(argv.into_iter().skip(1).collect());
    let longopts = Value::list(vec![text("help")]);

    let (opts, args) = match try_catch(interp, |interp| {
        call(interp, getopt_fn, &[cli_args, text("ntdh"), longopts])
    })? {
        Ok(pair) => {
            let items = interp.collect_iterable(&pair)?;
            let opts = items
                .first()
                .map(|v| interp.collect_iterable(v))
                .transpose()?
                .unwrap_or_default();
            let rest = items
                .get(1)
                .map(|v| interp.collect_iterable(v))
                .transpose()?
                .unwrap_or_default();
            (opts, rest)
        }
        Err(caught) => {
            if is_instance(interp, &caught.exc, &getopt_err)? {
                return caught.handle(interp, |interp, exc| {
                    let stderr = sys_attr(interp, "stderr")?;
                    print_file(interp, std::slice::from_ref(exc), stderr.clone())?;
                    print_file(interp, &[text(&usage)], stderr)?;
                    sys_exit(interp, Value::int(1))
                });
            }
            return Err(caught.reraise());
        }
    };

    let mut new_win = 0i64;
    for pair in opts {
        let kv = interp.collect_iterable(&pair)?;
        let opt = kv.first().and_then(Value::as_str).unwrap_or("");
        match opt {
            "-n" => new_win = 1,
            "-t" => new_win = 2,
            "-h" | "--help" => {
                let stderr = sys_attr(interp, "stderr")?;
                print_file(interp, &[text(&usage)], stderr)?;
                return sys_exit(interp, Value::none());
            }
            _ => {}
        }
    }

    if args.len() != 1 {
        let stderr = sys_attr(interp, "stderr")?;
        print_file(interp, &[text(&usage)], stderr)?;
        return sys_exit(interp, Value::int(1));
    }

    let url = args.into_iter().next().unwrap();
    let open_fn = wb_attr(interp, "open")?;
    call(interp, open_fn, &[url, Value::int(new_win)])?;
    print(interp, &[text("\x07")])?;
    Ok(Value::none())
}

// ── Post-load wiring ─────────────────────────────────────────────────────────

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let os_mod = interp.load_module("os")?;
    let shlex_mod = interp.load_module("shlex")?;
    let shutil_mod = interp.load_module("shutil")?;
    let sys_mod = interp.load_module("sys")?;
    let subprocess_mod = interp.load_module("subprocess")?;
    let threading_mod = interp.load_module("threading")?;
    let warnings_mod = interp.load_module("warnings")?;

    let rlock_cls = interp.get_attr(&threading_mod, "RLock")?;
    let lock_val = call(interp, rlock_cls, &[])?;

    let mut m = module.borrow_mut();
    m.attrs.insert("os".to_string(), os_mod);
    m.attrs.insert("shlex".to_string(), shlex_mod);
    m.attrs.insert("shutil".to_string(), shutil_mod);
    m.attrs.insert("sys".to_string(), sys_mod);
    m.attrs.insert("subprocess".to_string(), subprocess_mod);
    m.attrs.insert("threading".to_string(), threading_mod);
    m.attrs.insert("warnings".to_string(), warnings_mod);
    m.attrs.insert("_lock".to_string(), lock_val);

    // `Chromium = Chrome` exact alias (CPython 3.12.3 line 314).
    if let Some(chrome_cls) = m.attrs.get("Chrome").cloned() {
        m.attrs.insert("Chromium".to_string(), chrome_cls);
    }

    Ok(())
}

// ── Module surface ───────────────────────────────────────────────────────────

pyrust_module! {
    constants {
        "__doc__" => Value::string(MODULE_DOC),
        "__all__" => Value::list(vec![
            Value::string("Error"),
            Value::string("open"),
            Value::string("open_new"),
            Value::string("open_new_tab"),
            Value::string("get"),
            Value::string("register"),
        ]),
        "_browsers" => Value::dict(PyDict::default()),
        "_tryorder" => Value::none(),
        "_os_preferred_browser" => Value::none(),
    }

    exception Error(Exception);

    /// Parent class for all browsers. Do not use directly.
    class BaseBrowser {
        constants {
            "__doc__" => Value::string("Parent class for all browsers. Do not use directly."),
            "args" => Value::list(vec![Value::string("%s")]),
        }

        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(PyValue(Value::string("")))] name: PyValue,
        ) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "name", name.0.clone())?;
            _interp.assign_attr(self_val.0.clone(), "basename", name.0)?;
            Ok(Value::none())
        }

        fn open(
            #[positional_only] _self: PyValueRef<'_>,
            url: PyValue,
            #[default(PyValue(Value::int(0)))] new: PyValue,
            #[default(PyValue(Value::bool_(true)))] autoraise: PyValue,
        ) -> Result<Value> {
            let _ = (url, new, autoraise);
            Err(PyError::named("NotImplementedError", ""))
        }

        fn open_new(
            #[positional_only] self_val: PyValueRef<'_>,
            url: PyValue,
        ) -> Result<Value> {
            method(_interp, self_val.0, "open", &[url.0, Value::int(1)])
        }

        fn open_new_tab(
            #[positional_only] self_val: PyValueRef<'_>,
            url: PyValue,
        ) -> Result<Value> {
            method(_interp, self_val.0, "open", &[url.0, Value::int(2)])
        }
    }

    /// Class for all browsers started with a command and without remote functionality.
    class GenericBrowser("BaseBrowser") {
        constants {
            "__doc__" => Value::string(
                "Class for all browsers started with a command\n       and without remote functionality.",
            ),
        }

        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            name: PyValue,
        ) -> Result<Value> {
            generic_browser_init(_interp, self_val.0, name.0)
        }

        fn open(
            #[positional_only] self_val: PyValueRef<'_>,
            url: PyValue,
            #[default(PyValue(Value::int(0)))] new: PyValue,
            #[default(PyValue(Value::bool_(true)))] autoraise: PyValue,
        ) -> Result<Value> {
            let _ = (new, autoraise);
            generic_browser_open(_interp, self_val.0, &url.0)
        }
    }

    /// Class for all browsers which are to be started in the background.
    class BackgroundBrowser("GenericBrowser") {
        constants {
            "__doc__" => Value::string(
                "Class for all browsers which are to be started in the\n       background.",
            ),
        }

        fn open(
            #[positional_only] self_val: PyValueRef<'_>,
            url: PyValue,
            #[default(PyValue(Value::int(0)))] new: PyValue,
            #[default(PyValue(Value::bool_(true)))] autoraise: PyValue,
        ) -> Result<Value> {
            let _ = (new, autoraise);
            background_browser_open(_interp, self_val.0, &url.0)
        }
    }

    /// Parent class for all Unix browsers with remote functionality.
    class UnixBrowser("BaseBrowser") {
        constants {
            "__doc__" => Value::string("Parent class for all Unix browsers with remote functionality."),
            "raise_opts" => Value::none(),
            "background" => Value::bool_(false),
            "redirect_stdout" => Value::bool_(true),
            "remote_args" => Value::list(vec![Value::string("%action"), Value::string("%s")]),
            "remote_action" => Value::none(),
            "remote_action_newwin" => Value::none(),
            "remote_action_newtab" => Value::none(),
        }

        fn _invoke(
            #[positional_only] self_val: PyValueRef<'_>,
            args: PyValue,
            remote: PyValue,
            autoraise: PyValue,
            #[default(PyValue(Value::none()))] url: PyValue,
        ) -> Result<Value> {
            let _ = url;
            unix_browser_invoke(_interp, self_val.0, args.0, remote.0, autoraise.0)
        }

        fn open(
            #[positional_only] self_val: PyValueRef<'_>,
            url: PyValue,
            #[default(PyValue(Value::int(0)))] new: PyValue,
            #[default(PyValue(Value::bool_(true)))] autoraise: PyValue,
        ) -> Result<Value> {
            unix_browser_open(_interp, self_val.0, &url.0, &new.0, &autoraise.0)
        }
    }

    /// Launcher class for Mozilla browsers.
    class Mozilla("UnixBrowser") {
        constants {
            "__doc__" => Value::string("Launcher class for Mozilla browsers."),
            "remote_args" => Value::list(vec![Value::string("%action"), Value::string("%s")]),
            "remote_action" => Value::string(""),
            "remote_action_newwin" => Value::string("-new-window"),
            "remote_action_newtab" => Value::string("-new-tab"),
            "background" => Value::bool_(true),
        }
    }

    /// Launcher class for Epiphany browser.
    class Epiphany("UnixBrowser") {
        constants {
            "__doc__" => Value::string("Launcher class for Epiphany browser."),
            "raise_opts" => Value::list(vec![Value::string("-noraise"), Value::string("")]),
            "remote_args" => Value::list(vec![Value::string("%action"), Value::string("%s")]),
            "remote_action" => Value::string("-n"),
            "remote_action_newwin" => Value::string("-w"),
            "background" => Value::bool_(true),
        }
    }

    /// Launcher class for Google Chrome browser.
    class Chrome("UnixBrowser") {
        constants {
            "__doc__" => Value::string("Launcher class for Google Chrome browser."),
            "remote_args" => Value::list(vec![Value::string("%action"), Value::string("%s")]),
            "remote_action" => Value::string(""),
            "remote_action_newwin" => Value::string("--new-window"),
            "remote_action_newtab" => Value::string(""),
            "background" => Value::bool_(true),
        }
    }

    /// Launcher class for Opera browser.
    class Opera("UnixBrowser") {
        constants {
            "__doc__" => Value::string("Launcher class for Opera browser."),
            "remote_args" => Value::list(vec![Value::string("%action"), Value::string("%s")]),
            "remote_action" => Value::string(""),
            "remote_action_newwin" => Value::string("--new-window"),
            "remote_action_newtab" => Value::string(""),
            "background" => Value::bool_(true),
        }
    }

    /// Launcher class for Elinks browsers.
    class Elinks("UnixBrowser") {
        constants {
            "__doc__" => Value::string("Launcher class for Elinks browsers."),
            "remote_args" => Value::list(vec![
                Value::string("-remote"),
                Value::string("openURL(%s%action)"),
            ]),
            "remote_action" => Value::string(""),
            "remote_action_newwin" => Value::string(",new-window"),
            "remote_action_newtab" => Value::string(",new-tab"),
            "background" => Value::bool_(false),
            "redirect_stdout" => Value::bool_(false),
        }
    }

    /// Controller for the KDE File Manager (kfm, or Konqueror).
    class Konqueror("BaseBrowser") {
        constants {
            "__doc__" => Value::string(
                "Controller for the KDE File Manager (kfm, or Konqueror).\n\n    See the output of ``kfmclient --commands``\n    for more information on the Konqueror remote-control interface.\n    ",
            ),
        }

        fn open(
            #[positional_only] _self: PyValueRef<'_>,
            url: PyValue,
            #[default(PyValue(Value::int(0)))] new: PyValue,
            #[default(PyValue(Value::bool_(true)))] autoraise: PyValue,
        ) -> Result<Value> {
            let _ = autoraise;
            konqueror_open(_interp, &url.0, &new.0)
        }
    }

    /// Launcher class for Microsoft Edge browser.
    class Edge("UnixBrowser") {
        constants {
            "__doc__" => Value::string("Launcher class for Microsoft Edge browser."),
            "remote_args" => Value::list(vec![Value::string("%action"), Value::string("%s")]),
            "remote_action" => Value::string(""),
            "remote_action_newwin" => Value::string("--new-window"),
            "remote_action_newtab" => Value::string(""),
            "background" => Value::bool_(true),
        }
    }

    #[cfg(windows)]
    class WindowsDefault("BaseBrowser") {
        fn open(
            #[positional_only] _self: PyValueRef<'_>,
            url: PyValue,
            #[default(PyValue(Value::int(0)))] new: PyValue,
            #[default(PyValue(Value::bool_(true)))] autoraise: PyValue,
        ) -> Result<Value> {
            let _ = (new, autoraise);
            windows_default_open(_interp, &url.0)
        }
    }

    #[cfg(target_os = "macos")]
    class MacOSX("BaseBrowser") {
        constants {
            "__doc__" => Value::string(
                "Launcher class for Aqua browsers on Mac OS X\n\n        Optionally specify a browser name on instantiation.  Note that this\n        will not work for Aqua browsers if the user has moved the application\n        package after installation.\n\n        If no browser is specified, the default browser, as specified in the\n        Internet System Preferences panel, will be used.\n        ",
            ),
        }

        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            name: PyValue,
        ) -> Result<Value> {
            let cls_name = class_name_of(_interp, self_val.0)?;
            warn_deprecated(
                _interp,
                &format!("{cls_name} is deprecated in 3.11 use MacOSXOSAScript instead."),
            )?;
            _interp.assign_attr(self_val.0.clone(), "name", name.0)?;
            Ok(Value::none())
        }

        fn open(
            #[positional_only] self_val: PyValueRef<'_>,
            url: PyValue,
            #[default(PyValue(Value::int(0)))] new: PyValue,
            #[default(PyValue(Value::bool_(true)))] autoraise: PyValue,
        ) -> Result<Value> {
            let _ = autoraise;
            macosx_open(_interp, self_val.0, &url.0, &new.0)
        }
    }

    #[cfg(target_os = "macos")]
    class MacOSXOSAScript("BaseBrowser") {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(PyValue(Value::string("default")))] name: PyValue,
        ) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "name", name.0.clone())?;
            _interp.assign_attr(self_val.0.clone(), "basename", name.0)?;
            Ok(Value::none())
        }

        #[getter]
        fn _name(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let cls_name = class_name_of(_interp, self_val.0)?;
            warn_deprecated(
                _interp,
                &format!("{cls_name}._name is deprecated in 3.11 use {cls_name}.name instead."),
            )?;
            _interp.get_attr(self_val.0, "name")
        }

        #[setter("_name")]
        fn set_deprecated_name(
            #[positional_only] self_val: PyValueRef<'_>,
            val: PyValue,
        ) -> Result<Value> {
            let cls_name = class_name_of(_interp, self_val.0)?;
            warn_deprecated(
                _interp,
                &format!("{cls_name}._name is deprecated in 3.11 use {cls_name}.name instead."),
            )?;
            _interp.assign_attr(self_val.0.clone(), "name", val.0)?;
            Ok(Value::none())
        }

        fn open(
            #[positional_only] self_val: PyValueRef<'_>,
            url: PyValue,
            #[default(PyValue(Value::int(0)))] new: PyValue,
            #[default(PyValue(Value::bool_(true)))] autoraise: PyValue,
        ) -> Result<Value> {
            let _ = (new, autoraise);
            macosx_osa_open(_interp, self_val.0, &url.0)
        }
    }

    /// Register a browser connector.
    fn register(
        name: PyValue,
        klass: PyValue,
        #[default(PyValue(Value::none()))] instance: PyValue,
        #[keyword_only]
        #[default(false.into())]
        preferred: PyBool,
    ) -> Result<Value> {
        register_impl(_interp, name.0, klass.0, instance.0, *preferred)
    }

    /// Return a browser launcher instance appropriate for the environment.
    fn get(#[default(PyValue(Value::none()))] using: PyValue) -> Result<Value> {
        get_impl(_interp, using.0)
    }

    /// Display url using the default browser.
    fn open(
        url: PyValue,
        #[default(PyValue(Value::int(0)))] new: PyValue,
        #[default(PyValue(Value::bool_(true)))] autoraise: PyValue,
    ) -> Result<Value> {
        open_impl(_interp, url.0, new.0, autoraise.0)
    }

    /// Open url in a new window of the default browser.
    fn open_new(url: PyValue) -> Result<Value> {
        let open_fn = wb_attr(_interp, "open")?;
        call(_interp, open_fn, &[url.0, Value::int(1)])
    }

    /// Open url in a new page ("tab") of the default browser.
    fn open_new_tab(url: PyValue) -> Result<Value> {
        let open_fn = wb_attr(_interp, "open")?;
        call(_interp, open_fn, &[url.0, Value::int(2)])
    }

    /// Attempt to synthesize a controller based on existing controllers.
    fn _synthesize(
        browser: PyStr<'_>,
        #[keyword_only]
        #[default(false.into())]
        preferred: PyBool,
    ) -> Result<Value> {
        synthesize_impl(_interp, Value::string(&*browser), *preferred)
    }

    fn register_X_browsers() -> Result<Value> {
        register_x_browsers_impl(_interp)
    }

    fn register_standard_browsers() -> Result<Value> {
        register_standard_browsers_impl(_interp)
    }

    fn main() -> Result<Value> {
        webbrowser_main(_interp)
    }
}
