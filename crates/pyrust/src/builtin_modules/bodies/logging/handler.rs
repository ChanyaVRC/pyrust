//! `Handler`, `StreamHandler`, `FileHandler`, `NullHandler`, `_StderrHandler`,
//! `getHandlerByName`, `getHandlerNames`, and `_addHandlerRef`.

use crate::ast::BinaryOp;
use crate::error::{PyError, Result};
use crate::interpreter::{Interpreter, values_are_identical};
use crate::value::Value;

use super::formatter::default_formatter;
use super::support::{
    attr_str, attr_truthy, call, call_class_method, call_kw, check_level, class_name_of,
    get_level_name, getattr_opt, global, hasattr, is_exception_match, is_internal_frame,
    is_recursion_or_fatal, isinstance, method, mod_attr, mod_bool, new_handler_ref, new_rlock,
    repr_of, str_text, text_encoding, truthy, with_lock, with_state,
};

pub(super) fn handlers_dict() -> Result<Value> {
    match mod_attr("_handlers")? {
        Some(v) => Ok(v),
        None => with_state(|s| s.handlers.clone()),
    }
}

pub(super) fn handler_list_val() -> Result<Value> {
    match mod_attr("_handlerList")? {
        Some(v) => Ok(v),
        None => with_state(|s| s.handler_list.clone()),
    }
}

pub(super) fn add_handler_ref(interp: &mut Interpreter, handler: Value) -> Result<Value> {
    with_lock(interp, |interp| {
        let hlist = handler_list_val()?;
        let href = new_handler_ref(interp, handler)?;
        method(interp, &hlist, "append", &[href])?;
        Ok(Value::none())
    })
}

pub(super) fn get_handler_by_name(interp: &mut Interpreter, name: Value) -> Result<Value> {
    let handlers = handlers_dict()?;
    method(interp, &handlers, "get", &[name])
}

pub(super) fn get_handler_names(interp: &mut Interpreter) -> Result<Value> {
    let handlers = handlers_dict()?;
    let keys = method(interp, &handlers, "keys", &[])?;
    let set_val = call(interp, Value::builtin_function("set"), &[keys])?;
    call(interp, Value::builtin_function("frozenset"), &[set_val])
}

// ---------------------------------------------------------------------------
// Handler
// ---------------------------------------------------------------------------

pub(super) fn handler_init(
    interp: &mut Interpreter,
    self_val: &Value,
    level: &Value,
) -> Result<Value> {
    call_class_method(
        interp,
        "Filterer",
        "__init__",
        std::slice::from_ref(self_val),
        &[],
    )?;
    interp.assign_attr(self_val.clone(), "_name", Value::none())?;
    let checked = check_level(interp, level)?;
    interp.assign_attr(self_val.clone(), "level", checked)?;
    interp.assign_attr(self_val.clone(), "formatter", Value::none())?;
    interp.assign_attr(self_val.clone(), "_closed", Value::bool_(false))?;
    add_handler_ref(interp, self_val.clone())?;
    method(interp, self_val, "createLock", &[])?;
    Ok(Value::none())
}

pub(super) fn handler_get_name(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    interp.get_attr(self_val, "_name")
}

pub(super) fn handler_set_name(
    interp: &mut Interpreter,
    self_val: &Value,
    name: Value,
) -> Result<Value> {
    with_lock(interp, |interp| {
        let handlers = handlers_dict()?;
        let old_name = interp.get_attr(self_val, "_name")?;
        let has_old = interp.eval_binary(old_name.clone(), BinaryOp::In, handlers.clone())?;
        if truthy(interp, &has_old)? {
            method(interp, &handlers, "__delitem__", &[old_name])?;
        }
        interp.assign_attr(self_val.clone(), "_name", name.clone())?;
        if truthy(interp, &name)? {
            method(interp, &handlers, "__setitem__", &[name, self_val.clone()])?;
        }
        Ok(Value::none())
    })
}

pub(super) fn handler_create_lock(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let lock = new_rlock(interp)?;
    interp.assign_attr(self_val.clone(), "lock", lock)?;
    Ok(Value::none())
}

pub(super) fn handler_at_fork_reinit(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let lock = interp.get_attr(self_val, "lock")?;
    if truthy(interp, &lock)? {
        method(interp, &lock, "_at_fork_reinit", &[])?;
    }
    Ok(Value::none())
}

pub(super) fn handler_acquire(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let lock = interp.get_attr(self_val, "lock")?;
    if truthy(interp, &lock)? {
        method(interp, &lock, "acquire", &[])?;
    }
    Ok(Value::none())
}

pub(super) fn handler_release(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let lock = interp.get_attr(self_val, "lock")?;
    if truthy(interp, &lock)? {
        method(interp, &lock, "release", &[])?;
    }
    Ok(Value::none())
}

pub(super) fn handler_set_level(
    interp: &mut Interpreter,
    self_val: &Value,
    level: &Value,
) -> Result<Value> {
    let checked = check_level(interp, level)?;
    interp.assign_attr(self_val.clone(), "level", checked)?;
    Ok(Value::none())
}

pub(super) fn handler_format(
    interp: &mut Interpreter,
    self_val: &Value,
    record: &Value,
) -> Result<Value> {
    let formatter = interp.get_attr(self_val, "formatter")?;
    let fmt = if truthy(interp, &formatter)? {
        formatter
    } else {
        default_formatter()?
    };
    method(interp, &fmt, "format", std::slice::from_ref(record))
}

pub(super) fn handler_emit() -> Result<Value> {
    Err(PyError::named(
        "NotImplementedError",
        "emit must be implemented by Handler subclasses".to_string(),
    ))
}

pub(super) fn handler_handle(
    interp: &mut Interpreter,
    self_val: &Value,
    record: Value,
) -> Result<Value> {
    let rv = method(interp, self_val, "filter", std::slice::from_ref(&record))?;
    let log_record_cls = global("LogRecord")?;
    let rec = if isinstance(interp, &rv, &log_record_cls)? {
        rv.clone()
    } else {
        record
    };
    if truthy(interp, &rv)? {
        method(interp, self_val, "acquire", &[])?;
        let emit_res = method(interp, self_val, "emit", &[rec]);
        let rel_res = method(interp, self_val, "release", &[]);
        emit_res?;
        rel_res?;
    }
    Ok(rv)
}

pub(super) fn handler_set_formatter(
    interp: &mut Interpreter,
    self_val: &Value,
    fmt: Value,
) -> Result<Value> {
    interp.assign_attr(self_val.clone(), "formatter", fmt)?;
    Ok(Value::none())
}

pub(super) fn handler_close(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    with_lock(interp, |interp| {
        interp.assign_attr(self_val.clone(), "_closed", Value::bool_(true))?;
        let name = interp.get_attr(self_val, "_name")?;
        if truthy(interp, &name)? {
            let handlers = handlers_dict()?;
            let contains = interp.eval_binary(name.clone(), BinaryOp::In, handlers.clone())?;
            if truthy(interp, &contains)? {
                method(interp, &handlers, "__delitem__", &[name])?;
            }
        }
        Ok(Value::none())
    })
}

pub(super) fn handler_handle_error(interp: &mut Interpreter, record: &Value) -> Result<Value> {
    if !mod_bool(interp, "raiseExceptions", true)? {
        return Ok(Value::none());
    }
    let sys = interp.load_module("sys")?;
    let stderr = interp.get_attr(&sys, "stderr")?;
    if !truthy(interp, &stderr)? {
        return Ok(Value::none());
    }
    let exc_info = method(interp, &sys, "exc_info", &[])?;
    let t = interp.eval_index(&exc_info, Value::int(0))?;
    let v = interp.eval_index(&exc_info, Value::int(1))?;
    let tb = interp.eval_index(&exc_info, Value::int(2))?;

    let res = (|| -> Result<()> {
        method(
            interp,
            &stderr,
            "write",
            &[Value::string("--- Logging error ---\n")],
        )?;
        let tb_mod = interp.load_module("traceback")?;
        let print_exc = interp.get_attr(&tb_mod, "print_exception")?;
        call(
            interp,
            print_exc,
            &[t, v, tb.clone(), Value::none(), stderr.clone()],
        )?;
        method(interp, &stderr, "write", &[Value::string("Call stack:\n")])?;

        let mut frame = if tb.is_none() {
            Value::none()
        } else {
            interp.get_attr(&tb, "tb_frame")?
        };
        while truthy(interp, &frame)? && is_internal_frame(interp, &frame)? {
            frame = interp.get_attr(&frame, "f_back")?;
        }
        if truthy(interp, &frame)? {
            let print_stack = interp.get_attr(&tb_mod, "print_stack")?;
            call_kw(interp, print_stack, &[frame], &[("file", stderr.clone())])?;
        } else {
            let filename = attr_str(interp, record, "filename")?;
            let lineno = attr_str(interp, record, "lineno")?;
            method(
                interp,
                &stderr,
                "write",
                &[Value::string(format!(
                    "Logged from file {filename}, line {lineno}\n"
                ))],
            )?;
        }

        let msg_res = (|| -> Result<()> {
            let msg = interp.get_attr(record, "msg")?;
            let args = interp.get_attr(record, "args")?;
            let msg_repr = repr_of(interp, &msg)?;
            let args_str = str_text(interp, &args)?;
            method(
                interp,
                &stderr,
                "write",
                &[Value::string(format!(
                    "Message: {msg_repr}\nArguments: {args_str}\n"
                ))],
            )?;
            Ok(())
        })();
        if let Err(err) = msg_res {
            if is_recursion_or_fatal(interp, &err) {
                return Err(err);
            }
            method(
                interp,
                &stderr,
                "write",
                &[Value::string(
                    "Unable to print the message and arguments - possible formatting error.\nUse the traceback above to help find the error.\n",
                )],
            )?;
        }
        Ok(())
    })();

    if let Err(err) = res
        && !is_exception_match(interp, &err, "OSError")
    {
        return Err(err);
    }
    Ok(Value::none())
}

pub(super) fn handler_repr(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let level_val = interp.get_attr(self_val, "level")?;
    let level_name = get_level_name(interp, &level_val)?;
    let level = str_text(interp, &level_name)?;
    let cls_name = class_name_of(interp, self_val)?;
    Ok(Value::string(format!("<{cls_name} ({level})>")))
}

// ---------------------------------------------------------------------------
// StreamHandler
// ---------------------------------------------------------------------------

pub(super) fn stream_handler_init(
    interp: &mut Interpreter,
    self_val: &Value,
    stream: Value,
) -> Result<Value> {
    call_class_method(
        interp,
        "Handler",
        "__init__",
        std::slice::from_ref(self_val),
        &[],
    )?;
    let final_stream = if stream.is_none() {
        let sys = interp.load_module("sys")?;
        interp.get_attr(&sys, "stderr")?
    } else {
        stream
    };
    interp.assign_attr(self_val.clone(), "stream", final_stream)?;
    Ok(Value::none())
}

pub(super) fn stream_handler_flush(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    method(interp, self_val, "acquire", &[])?;
    let flush_res = (|| -> Result<()> {
        let stream = interp.get_attr(self_val, "stream")?;
        if truthy(interp, &stream)? && hasattr(interp, &stream, "flush")? {
            method(interp, &stream, "flush", &[])?;
        }
        Ok(())
    })();
    let rel_res = method(interp, self_val, "release", &[]);
    flush_res?;
    rel_res?;
    Ok(Value::none())
}

pub(super) fn stream_handler_emit(
    interp: &mut Interpreter,
    self_val: &Value,
    record: &Value,
) -> Result<Value> {
    let run = (|| -> Result<()> {
        let msg = method(interp, self_val, "format", std::slice::from_ref(record))?;
        let stream = interp.get_attr(self_val, "stream")?;
        let term = interp.get_attr(self_val, "terminator")?;
        let line = interp.eval_binary(msg, BinaryOp::Add, term)?;
        method(interp, &stream, "write", &[line])?;
        method(interp, self_val, "flush", &[])?;
        Ok(())
    })();

    if let Err(err) = run {
        if is_recursion_or_fatal(interp, &err) {
            return Err(err);
        }
        // Populate `sys.exc_info()` (with traceback) for `self.handleError(record)`
        // just as a Python `except Exception:` block does.
        let exc_val = interp.materialize_pyerror(err)?;
        if let crate::value::ValueKind::PyInstance(inst) = exc_val.kind() {
            let existing = inst
                .borrow()
                .attrs
                .get_cloned_or_slot("__traceback__")
                .unwrap_or_else(Value::none);
            if existing.is_none() {
                let tb = interp.build_deferred_traceback(pyrust_core::get_current_vm_line() as i64);
                inst.borrow_mut().attrs.insert_slot("__traceback__", tb);
            }
        }
        let saved_active = interp.active_exception.replace(exc_val.clone());
        let mark = interp.enter_native_handler(&exc_val);
        let handle_res = method(
            interp,
            self_val,
            "handleError",
            std::slice::from_ref(record),
        );
        interp.active_exception = saved_active;
        interp.leave_native_handler(mark);
        handle_res?;
    }
    Ok(Value::none())
}

pub(super) fn stream_handler_set_stream(
    interp: &mut Interpreter,
    self_val: &Value,
    stream: Value,
) -> Result<Value> {
    let cur = interp.get_attr(self_val, "stream")?;
    if values_are_identical(&stream, &cur) {
        return Ok(Value::none());
    }
    method(interp, self_val, "acquire", &[])?;
    let res = (|| -> Result<()> {
        method(interp, self_val, "flush", &[])?;
        interp.assign_attr(self_val.clone(), "stream", stream)?;
        Ok(())
    })();
    let rel = method(interp, self_val, "release", &[]);
    res?;
    rel?;
    Ok(cur)
}

pub(super) fn stream_handler_repr(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let level_val = interp.get_attr(self_val, "level")?;
    let level_name = get_level_name(interp, &level_val)?;
    let level = str_text(interp, &level_name)?;
    let stream = interp.get_attr(self_val, "stream")?;
    let name_val = getattr_opt(interp, &stream, "name")?.unwrap_or_else(|| Value::string(""));
    let mut name = str_text(interp, &name_val)?;
    if !name.is_empty() {
        name.push(' ');
    }
    let cls_name = class_name_of(interp, self_val)?;
    Ok(Value::string(format!("<{cls_name} {name}({level})>")))
}

// ---------------------------------------------------------------------------
// FileHandler
// ---------------------------------------------------------------------------

pub(super) fn file_handler_init(
    interp: &mut Interpreter,
    self_val: &Value,
    filename: Value,
    mode: Value,
    encoding: Value,
    delay: bool,
    errors: Value,
) -> Result<Value> {
    let os = interp.load_module("os")?;
    let fspath = interp.get_attr(&os, "fspath")?;
    let fname = call(interp, fspath, &[filename])?;
    let os_path = interp.get_attr(&os, "path")?;
    let base_filename = method(interp, &os_path, "abspath", &[fname])?;

    interp.assign_attr(self_val.clone(), "baseFilename", base_filename)?;
    interp.assign_attr(self_val.clone(), "mode", mode.clone())?;
    let mode_str = str_text(interp, &mode)?;
    let final_encoding = if !mode_str.contains('b') {
        text_encoding(interp, &encoding)?
    } else {
        encoding
    };
    interp.assign_attr(self_val.clone(), "encoding", final_encoding)?;
    interp.assign_attr(self_val.clone(), "errors", errors)?;
    interp.assign_attr(self_val.clone(), "delay", Value::bool_(delay))?;
    let open_fn = with_state(|s| s.open_log_file_fn.clone())?;
    interp.assign_attr(self_val.clone(), "_builtin_open", open_fn)?;

    if delay {
        call_class_method(
            interp,
            "Handler",
            "__init__",
            std::slice::from_ref(self_val),
            &[],
        )?;
        interp.assign_attr(self_val.clone(), "stream", Value::none())?;
    } else {
        let opened = method(interp, self_val, "_open", &[])?;
        call_class_method(
            interp,
            "StreamHandler",
            "__init__",
            &[self_val.clone(), opened],
            &[],
        )?;
    }
    Ok(Value::none())
}

pub(super) fn file_handler_close(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    method(interp, self_val, "acquire", &[])?;
    let res = (|| -> Result<()> {
        let inner = (|| -> Result<()> {
            let stream = interp.get_attr(self_val, "stream")?;
            if truthy(interp, &stream)? {
                let flush_res = method(interp, self_val, "flush", &[]);
                let stream_now = interp.get_attr(self_val, "stream")?;
                interp.assign_attr(self_val.clone(), "stream", Value::none())?;
                if hasattr(interp, &stream_now, "close")? {
                    let close_res = method(interp, &stream_now, "close", &[]);
                    flush_res?;
                    close_res?;
                } else {
                    flush_res?;
                }
            }
            Ok(())
        })();
        let super_close = call_class_method(
            interp,
            "StreamHandler",
            "close",
            std::slice::from_ref(self_val),
            &[],
        );
        inner?;
        super_close?;
        Ok(())
    })();
    let rel = method(interp, self_val, "release", &[]);
    res?;
    rel?;
    Ok(Value::none())
}

pub(super) fn file_handler_open(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let open_func = interp.get_attr(self_val, "_builtin_open")?;
    let base_filename = interp.get_attr(self_val, "baseFilename")?;
    let mode = interp.get_attr(self_val, "mode")?;
    let encoding = interp.get_attr(self_val, "encoding")?;
    let errors = interp.get_attr(self_val, "errors")?;
    call_kw(
        interp,
        open_func,
        &[base_filename, mode],
        &[("encoding", encoding), ("errors", errors)],
    )
}

pub(super) fn file_handler_emit(
    interp: &mut Interpreter,
    self_val: &Value,
    record: &Value,
) -> Result<Value> {
    let stream = interp.get_attr(self_val, "stream")?;
    if stream.is_none() {
        let mode = attr_str(interp, self_val, "mode")?;
        let closed = attr_truthy(interp, self_val, "_closed")?;
        if mode != "w" || !closed {
            let opened = method(interp, self_val, "_open", &[])?;
            interp.assign_attr(self_val.clone(), "stream", opened)?;
        }
    }
    let stream_after = interp.get_attr(self_val, "stream")?;
    if truthy(interp, &stream_after)? {
        call_class_method(
            interp,
            "StreamHandler",
            "emit",
            &[self_val.clone(), record.clone()],
            &[],
        )?;
    }
    Ok(Value::none())
}

pub(super) fn file_handler_repr(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let level_val = interp.get_attr(self_val, "level")?;
    let level_name = get_level_name(interp, &level_val)?;
    let level = str_text(interp, &level_name)?;
    let base_filename = attr_str(interp, self_val, "baseFilename")?;
    let cls_name = class_name_of(interp, self_val)?;
    Ok(Value::string(format!(
        "<{cls_name} {base_filename} ({level})>"
    )))
}

// ---------------------------------------------------------------------------
// NullHandler
// ---------------------------------------------------------------------------

pub(super) fn null_handler_create_lock(
    interp: &mut Interpreter,
    self_val: &Value,
) -> Result<Value> {
    interp.assign_attr(self_val.clone(), "lock", Value::none())?;
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// _StderrHandler
// ---------------------------------------------------------------------------

pub(super) fn stderr_handler_init(
    interp: &mut Interpreter,
    self_val: &Value,
    level: Value,
) -> Result<Value> {
    call_class_method(
        interp,
        "Handler",
        "__init__",
        &[self_val.clone(), level],
        &[],
    )?;
    Ok(Value::none())
}

pub(super) fn stderr_handler_stream(interp: &mut Interpreter) -> Result<Value> {
    let sys = interp.load_module("sys")?;
    interp.get_attr(&sys, "stderr")
}
