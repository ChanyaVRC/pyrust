//! Native Rust implementation of `unittest._log` (`_LoggingWatcher`,
//! `_CapturingHandler`, and `_AssertLogsContext`).

use std::rc::Rc;

use crate::error::Result;
use crate::interpreter::Interpreter;
use crate::value::Value;

use super::support::{
    call, class_of, isinstance, method, py_len, repr_of, set_class_base, setattr_val, str_of,
    truthy, with_state, with_state_mut,
};

pub(super) const LOGGING_FORMAT: &str = "%(levelname)s:%(name)s:%(message)s";

/// Lazily wire `_CapturingHandler`'s base class to `logging.Handler` the first
/// time logging assertions are used so `import unittest` does not eagerly pull
/// in `logging`.
fn ensure_capturing_handler_base(interp: &mut Interpreter) -> Result<Value> {
    let logging_mod = interp.load_module("logging")?;
    let already_wired = with_state(|s| s.capturing_handler_wired)?;
    if !already_wired {
        let handler_cls = class_of(
            Some(interp.get_attr(&logging_mod, "Handler")?),
            "logging.Handler",
        )?;
        let cap_cls = with_state(|s| Rc::clone(&s.capturing_handler_cls))?;
        set_class_base(&cap_cls, &handler_cls);
        with_state_mut(|s| s.capturing_handler_wired = true)?;
    }
    Ok(logging_mod)
}

/// `_CapturingHandler.__init__(self)`.
pub(super) fn capturing_handler_init(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let logging_mod = ensure_capturing_handler_base(interp)?;
    let handler_cls = interp.get_attr(&logging_mod, "Handler")?;
    let handler_init = interp.get_attr(&handler_cls, "__init__")?;
    let _ = call(interp, handler_init, std::slice::from_ref(self_val))?;
    let watcher_cls = with_state(|s| s.logging_watcher_cls.clone())?;
    let watcher = call(
        interp,
        watcher_cls,
        &[Value::list(Vec::new()), Value::list(Vec::new())],
    )?;
    setattr_val(interp, self_val, "watcher", watcher)?;
    Ok(Value::none())
}

/// `_CapturingHandler.emit(self, record)`.
pub(super) fn capturing_handler_emit(
    interp: &mut Interpreter,
    self_val: &Value,
    record: Value,
) -> Result<Value> {
    let watcher = interp.get_attr(self_val, "watcher")?;
    let records = interp.get_attr(&watcher, "records")?;
    let _ = method(interp, &records, "append", std::slice::from_ref(&record))?;
    let msg = method(interp, self_val, "format", &[record])?;
    let output = interp.get_attr(&watcher, "output")?;
    let _ = method(interp, &output, "append", &[msg])?;
    Ok(Value::none())
}

/// `_AssertLogsContext.__init__(self, test_case, logger_name, level, no_logs)`.
pub(super) fn assert_logs_init(
    interp: &mut Interpreter,
    self_val: &Value,
    test_case: Value,
    logger_name: Value,
    level: Value,
    no_logs: Value,
) -> Result<Value> {
    let logging_mod = ensure_capturing_handler_base(interp)?;
    setattr_val(interp, self_val, "test_case", test_case)?;
    setattr_val(interp, self_val, "logger_name", logger_name)?;
    let resolved_level = if truthy(interp, &level)? {
        let name_to_level = interp.get_attr(&logging_mod, "_nameToLevel")?;
        method(interp, &name_to_level, "get", &[level.clone(), level])?
    } else {
        interp.get_attr(&logging_mod, "INFO")?
    };
    setattr_val(interp, self_val, "level", resolved_level)?;
    setattr_val(interp, self_val, "msg", Value::none())?;
    setattr_val(interp, self_val, "no_logs", no_logs)?;
    Ok(Value::none())
}

/// `_AssertLogsContext.__enter__(self)`.
pub(super) fn assert_logs_enter(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let logging_mod = ensure_capturing_handler_base(interp)?;
    let logger_name = interp.get_attr(self_val, "logger_name")?;
    let logger_cls = interp.get_attr(&logging_mod, "Logger")?;
    let logger = if isinstance(interp, &logger_name, &logger_cls)? {
        logger_name
    } else {
        method(interp, &logging_mod, "getLogger", &[logger_name])?
    };
    setattr_val(interp, self_val, "logger", logger.clone())?;

    let fmt_str = interp.get_attr(self_val, "LOGGING_FORMAT")?;
    let formatter_cls = interp.get_attr(&logging_mod, "Formatter")?;
    let formatter = call(interp, formatter_cls, &[fmt_str])?;

    let cap_cls = with_state(|s| Value::py_class(Rc::clone(&s.capturing_handler_cls)))?;
    let handler = call(interp, cap_cls, &[])?;
    let level = interp.get_attr(self_val, "level")?;
    let _ = method(interp, &handler, "setLevel", std::slice::from_ref(&level))?;
    let _ = method(interp, &handler, "setFormatter", &[formatter])?;
    let watcher = interp.get_attr(&handler, "watcher")?;
    setattr_val(interp, self_val, "watcher", watcher.clone())?;

    let cur_handlers = interp.get_attr(&logger, "handlers")?;
    let old_handlers = Value::list(interp.collect_iterable(&cur_handlers)?);
    let old_level = interp.get_attr(&logger, "level")?;
    let old_propagate = interp.get_attr(&logger, "propagate")?;
    setattr_val(interp, self_val, "old_handlers", old_handlers)?;
    setattr_val(interp, self_val, "old_level", old_level)?;
    setattr_val(interp, self_val, "old_propagate", old_propagate)?;

    setattr_val(interp, &logger, "handlers", Value::list(vec![handler]))?;
    let _ = method(interp, &logger, "setLevel", &[level])?;
    setattr_val(interp, &logger, "propagate", Value::bool_(false))?;

    let no_logs = interp.get_attr(self_val, "no_logs")?;
    if truthy(interp, &no_logs)? {
        Ok(Value::none())
    } else {
        Ok(watcher)
    }
}

/// `_AssertLogsContext.__exit__(self, exc_type, exc_value, tb)`.
pub(super) fn assert_logs_exit(
    interp: &mut Interpreter,
    self_val: &Value,
    exc_type: Value,
) -> Result<Value> {
    let logger = interp.get_attr(self_val, "logger")?;
    let old_handlers = interp.get_attr(self_val, "old_handlers")?;
    let old_propagate = interp.get_attr(self_val, "old_propagate")?;
    let old_level = interp.get_attr(self_val, "old_level")?;
    setattr_val(interp, &logger, "handlers", old_handlers)?;
    setattr_val(interp, &logger, "propagate", old_propagate)?;
    let _ = method(interp, &logger, "setLevel", &[old_level])?;

    if !exc_type.is_none() {
        return Ok(Value::bool_(false));
    }

    let watcher = interp.get_attr(self_val, "watcher")?;
    let records = interp.get_attr(&watcher, "records")?;
    let rec_len = py_len(interp, &records)?;
    let no_logs = interp.get_attr(self_val, "no_logs")?;
    if truthy(interp, &no_logs)? {
        if rec_len > 0 {
            let output = interp.get_attr(&watcher, "output")?;
            let out_repr = repr_of(interp, &output)?;
            let msg = format!("Unexpected logs found: {out_repr}");
            let _ = method(interp, self_val, "_raiseFailure", &[Value::string(msg)])?;
        }
    } else if rec_len == 0 {
        let logging_mod = interp.load_module("logging")?;
        let level = interp.get_attr(self_val, "level")?;
        let level_val = method(interp, &logging_mod, "getLevelName", &[level])?;
        let level_name = str_of(interp, &level_val)?;
        let logger_name_val = interp.get_attr(&logger, "name")?;
        let logger_name = str_of(interp, &logger_name_val)?;
        let msg = format!("no logs of level {level_name} or higher triggered on {logger_name}");
        let _ = method(interp, self_val, "_raiseFailure", &[Value::string(msg)])?;
    }
    Ok(Value::none())
}
