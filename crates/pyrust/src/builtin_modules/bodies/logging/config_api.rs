//! Module-level configuration, convenience logging functions, `disable`,
//! `shutdown`, `captureWarnings`, and `_showwarning`.

use indexmap::IndexMap;

use crate::ast::BinaryOp;
use crate::error::Result;
use crate::interpreter::Interpreter;
use crate::value::Value;

use super::formatter::{styles_dict, styles_keys_csv};
use super::handler::handler_list_val;
use super::logger::get_logger;
use super::support::{
    call, call_kw, getattr_opt, global, is_exception_match, method, method_expanded, mod_attr,
    mod_bool, set_mod_attr, str_text, text_encoding, truthy, value_error, warn_deprecated,
    with_lock, with_state, with_state_mut,
};

fn live_root() -> Result<Value> {
    match mod_attr("root")? {
        Some(v) => Ok(v),
        None => with_state(|s| s.root.clone()),
    }
}

fn ensure_root_configured(interp: &mut Interpreter, root: &Value) -> Result<()> {
    let handlers = interp.get_attr(root, "handlers")?;
    let len_val = call(interp, Value::builtin_function("len"), &[handlers])?;
    if !truthy(interp, &len_val)? {
        let bc = global("basicConfig")?;
        call(interp, bc, &[])?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// basicConfig
// ---------------------------------------------------------------------------

pub(super) fn basic_config(
    interp: &mut Interpreter,
    mut kwargs: IndexMap<String, Value>,
) -> Result<Value> {
    with_lock(interp, |interp| {
        let r = live_root()?;
        let force = match kwargs.shift_remove("force") {
            Some(v) => truthy(interp, &v)?,
            None => false,
        };
        let mut encoding = kwargs.shift_remove("encoding").unwrap_or_else(Value::none);
        let mut errors = kwargs
            .shift_remove("errors")
            .unwrap_or_else(|| Value::string("backslashreplace"));

        if force {
            let handlers = interp.get_attr(&r, "handlers")?;
            let snapshot = interp.collect_iterable(&handlers)?;
            for h in snapshot {
                method(interp, &r, "removeHandler", std::slice::from_ref(&h))?;
                method(interp, &h, "close", &[])?;
            }
        }

        let current_handlers = interp.get_attr(&r, "handlers")?;
        let cur_len = call(interp, Value::builtin_function("len"), &[current_handlers])?;
        if !truthy(interp, &cur_len)? {
            let mut handlers_opt = kwargs.shift_remove("handlers").filter(|v| !v.is_none());
            if handlers_opt.is_none() {
                if kwargs.contains_key("stream") && kwargs.contains_key("filename") {
                    return Err(value_error(
                        "'stream' and 'filename' should not be specified together",
                    ));
                }
            } else if kwargs.contains_key("stream") || kwargs.contains_key("filename") {
                return Err(value_error(
                    "'stream' or 'filename' should not be specified together with 'handlers'",
                ));
            }

            if handlers_opt.is_none() {
                let filename = kwargs.shift_remove("filename").unwrap_or_else(Value::none);
                let mode = kwargs
                    .shift_remove("filemode")
                    .unwrap_or_else(|| Value::string("a"));
                let h = if truthy(interp, &filename)? {
                    let mode_s = str_text(interp, &mode)?;
                    if mode_s.contains('b') {
                        errors = Value::none();
                    } else {
                        encoding = text_encoding(interp, &encoding)?;
                    }
                    let fh_cls = global("FileHandler")?;
                    call_kw(
                        interp,
                        fh_cls,
                        &[filename, mode],
                        &[("encoding", encoding), ("errors", errors)],
                    )?
                } else {
                    let stream = kwargs.shift_remove("stream").unwrap_or_else(Value::none);
                    let sh_cls = global("StreamHandler")?;
                    call(interp, sh_cls, &[stream])?
                };
                handlers_opt = Some(Value::list(vec![h]));
            }

            let dfs = kwargs.shift_remove("datefmt").unwrap_or_else(Value::none);
            let style = kwargs
                .shift_remove("style")
                .unwrap_or_else(|| Value::string("%"));
            let styles = styles_dict()?;
            let style_ok = interp.eval_binary(style.clone(), BinaryOp::In, styles.clone())?;
            if !truthy(interp, &style_ok)? {
                let keys = styles_keys_csv(interp, &styles)?;
                return Err(value_error(format!("Style must be one of: {keys}")));
            }
            let entry = interp.eval_index(&styles, style.clone())?;
            let default_fs = interp.eval_index(&entry, Value::int(1))?;
            let fs = kwargs.shift_remove("format").unwrap_or(default_fs);

            let fmt_cls = global("Formatter")?;
            let fmt = call(interp, fmt_cls, &[fs, dfs, style])?;

            if let Some(handlers_val) = handlers_opt {
                let items = interp.collect_iterable(&handlers_val)?;
                for h in items {
                    let h_fmt = interp.get_attr(&h, "formatter")?;
                    if h_fmt.is_none() {
                        method(interp, &h, "setFormatter", std::slice::from_ref(&fmt))?;
                    }
                    method(interp, &r, "addHandler", &[h])?;
                }
            }

            if let Some(level) = kwargs.shift_remove("level")
                && !level.is_none()
            {
                method(interp, &r, "setLevel", &[level])?;
            }

            if !kwargs.is_empty() {
                let keys: Vec<&str> = kwargs.keys().map(String::as_str).collect();
                return Err(value_error(format!(
                    "Unrecognised argument(s): {}",
                    keys.join(", ")
                )));
            }
        }
        Ok(Value::none())
    })
}

// ---------------------------------------------------------------------------
// Module-level convenience logging functions
// ---------------------------------------------------------------------------

fn root_convenience(
    interp: &mut Interpreter,
    method_name: &str,
    msg: Value,
    args: &[Value],
    kwargs: &[(String, Value)],
) -> Result<Value> {
    let r = live_root()?;
    ensure_root_configured(interp, &r)?;
    let mut pos = Vec::with_capacity(args.len() + 1);
    pos.push(msg);
    pos.extend(args.iter().cloned());
    method_expanded(interp, &r, method_name, &pos, kwargs)
}

pub(super) fn critical(
    interp: &mut Interpreter,
    msg: Value,
    args: &[Value],
    kwargs: &[(String, Value)],
) -> Result<Value> {
    root_convenience(interp, "critical", msg, args, kwargs)
}

pub(super) fn fatal(
    interp: &mut Interpreter,
    msg: Value,
    args: &[Value],
    kwargs: &[(String, Value)],
) -> Result<Value> {
    critical(interp, msg, args, kwargs)
}

pub(super) fn error(
    interp: &mut Interpreter,
    msg: Value,
    args: &[Value],
    kwargs: &[(String, Value)],
) -> Result<Value> {
    root_convenience(interp, "error", msg, args, kwargs)
}

pub(super) fn exception(
    interp: &mut Interpreter,
    msg: Value,
    args: &[Value],
    exc_info: Value,
    kwargs: &[(String, Value)],
) -> Result<Value> {
    let mut kw = Vec::with_capacity(kwargs.len() + 1);
    kw.push(("exc_info".to_string(), exc_info));
    kw.extend(kwargs.iter().cloned());
    error(interp, msg, args, &kw)
}

pub(super) fn warning(
    interp: &mut Interpreter,
    msg: Value,
    args: &[Value],
    kwargs: &[(String, Value)],
) -> Result<Value> {
    root_convenience(interp, "warning", msg, args, kwargs)
}

pub(super) fn warn(
    interp: &mut Interpreter,
    msg: Value,
    args: &[Value],
    kwargs: &[(String, Value)],
) -> Result<Value> {
    warn_deprecated(
        interp,
        "The 'warn' function is deprecated, use 'warning' instead",
    )?;
    warning(interp, msg, args, kwargs)
}

pub(super) fn info(
    interp: &mut Interpreter,
    msg: Value,
    args: &[Value],
    kwargs: &[(String, Value)],
) -> Result<Value> {
    root_convenience(interp, "info", msg, args, kwargs)
}

pub(super) fn debug(
    interp: &mut Interpreter,
    msg: Value,
    args: &[Value],
    kwargs: &[(String, Value)],
) -> Result<Value> {
    root_convenience(interp, "debug", msg, args, kwargs)
}

pub(super) fn log(
    interp: &mut Interpreter,
    level: Value,
    msg: Value,
    args: &[Value],
    kwargs: &[(String, Value)],
) -> Result<Value> {
    let r = live_root()?;
    ensure_root_configured(interp, &r)?;
    let mut pos = Vec::with_capacity(args.len() + 2);
    pos.push(level);
    pos.push(msg);
    pos.extend(args.iter().cloned());
    method_expanded(interp, &r, "log", &pos, kwargs)
}

pub(super) fn disable(interp: &mut Interpreter, level: Value) -> Result<Value> {
    let r = live_root()?;
    let manager = interp.get_attr(&r, "manager")?;
    interp.assign_attr(manager.clone(), "disable", level)?;
    method(interp, &manager, "_clear_cache", &[])?;
    Ok(Value::none())
}

pub(super) fn shutdown(interp: &mut Interpreter, handler_list_opt: Option<Value>) -> Result<Value> {
    let list_val = match handler_list_opt {
        Some(v) => v,
        None => handler_list_val()?,
    };
    let mut items = interp.collect_iterable(&list_val)?;
    items.reverse();
    for wr in items {
        let step = (|| -> Result<()> {
            let h = call(interp, wr, &[])?;
            if truthy(interp, &h)? {
                let inner = (|| -> Result<()> {
                    method(interp, &h, "acquire", &[])?;
                    let flush_on_close = match getattr_opt(interp, &h, "flushOnClose")? {
                        Some(v) => truthy(interp, &v)?,
                        None => true,
                    };
                    if flush_on_close {
                        method(interp, &h, "flush", &[])?;
                    }
                    method(interp, &h, "close", &[])?;
                    Ok(())
                })();
                let ignored = match inner {
                    Ok(()) => Ok(()),
                    Err(err)
                        if is_exception_match(interp, &err, "OSError")
                            || is_exception_match(interp, &err, "ValueError") =>
                    {
                        Ok(())
                    }
                    Err(err) => Err(err),
                };
                let rel = method(interp, &h, "release", &[]);
                ignored?;
                rel?;
            }
            Ok(())
        })();
        if let Err(err) = step
            && mod_bool(interp, "raiseExceptions", true)?
        {
            return Err(err);
        }
    }
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// Warnings integration (`_showwarning`, `captureWarnings`)
// ---------------------------------------------------------------------------

pub(super) fn showwarning(
    interp: &mut Interpreter,
    message: Value,
    category: Value,
    filename: Value,
    lineno: Value,
    file: Value,
    line: Value,
) -> Result<Value> {
    if !file.is_none() {
        let orig = with_state(|s| s.warnings_showwarning.clone())?;
        if let Some(orig_fn) = orig {
            call(
                interp,
                orig_fn,
                &[message, category, filename, lineno, file, line],
            )?;
        }
    } else {
        let warnings_mod = interp.load_module("warnings")?;
        let fmt_warn = interp.get_attr(&warnings_mod, "formatwarning")?;
        let s = call(
            interp,
            fmt_warn,
            &[message, category, filename, lineno, line],
        )?;
        let logger = get_logger(interp, Value::string("py.warnings"))?;
        let handlers = interp.get_attr(&logger, "handlers")?;
        if !truthy(interp, &handlers)? {
            let null_cls = global("NullHandler")?;
            let nh = call(interp, null_cls, &[])?;
            method(interp, &logger, "addHandler", &[nh])?;
        }
        let s_str = call(interp, Value::builtin_function("str"), &[s])?;
        method(interp, &logger, "warning", &[s_str])?;
    }
    Ok(Value::none())
}

pub(super) fn capture_warnings(interp: &mut Interpreter, capture: bool) -> Result<Value> {
    let warnings_mod = interp.load_module("warnings")?;
    if capture {
        let already = with_state(|s| s.warnings_showwarning.is_some())?;
        if !already {
            let orig = interp.get_attr(&warnings_mod, "showwarning")?;
            let hook = with_state(|s| s.showwarning_fn.clone())?;
            with_state_mut(|s| {
                s.warnings_showwarning = Some(orig.clone());
            })?;
            set_mod_attr("_warnings_showwarning", orig)?;
            interp.assign_attr(warnings_mod, "showwarning", hook)?;
        }
    } else {
        let orig_opt = with_state_mut(|s| s.warnings_showwarning.take())?;
        if let Some(orig) = orig_opt {
            interp.assign_attr(warnings_mod, "showwarning", orig)?;
            set_mod_attr("_warnings_showwarning", Value::none())?;
        }
    }
    Ok(Value::none())
}
