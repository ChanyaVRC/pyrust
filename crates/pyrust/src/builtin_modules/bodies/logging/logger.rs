//! `PlaceHolder`, `Manager`, `Logger`, `RootLogger`, `LoggerAdapter`,
//! `getLogger`, `setLoggerClass`, and `getLoggerClass`.

use crate::ast::BinaryOp;
use crate::error::{PyError, Result};
use crate::interpreter::{Interpreter, lookup_exc_class, values_are_identical};
use crate::value::{PyDict, Value, ValueKind};

use super::record::get_log_record_factory;
use super::support::{
    CRITICAL, DEBUG, ERROR, INFO, NOTSET, WARNING, attr_str, attr_truthy, call, call_class_method,
    call_kw, check_level, class_name_of, get_level_name, getattr_opt, global, is_exception_match,
    is_int_value, is_internal_frame, is_str_value, isinstance, issubclass, method, method_expanded,
    mod_attr, mod_bool, repr_of, set_mod_attr, str_text, truthy, type_error, warn_deprecated,
    with_lock, with_state, with_state_mut,
};

// ---------------------------------------------------------------------------
// PlaceHolder
// ---------------------------------------------------------------------------

pub(super) fn placeholder_init(
    interp: &mut Interpreter,
    self_val: &Value,
    alogger: Value,
) -> Result<Value> {
    let d = Value::dict(PyDict::default());
    method(interp, &d, "__setitem__", &[alogger, Value::none()])?;
    interp.assign_attr(self_val.clone(), "loggerMap", d)?;
    Ok(Value::none())
}

pub(super) fn placeholder_append(
    interp: &mut Interpreter,
    self_val: &Value,
    alogger: Value,
) -> Result<Value> {
    let map = interp.get_attr(self_val, "loggerMap")?;
    let contains = interp.eval_binary(alogger.clone(), BinaryOp::In, map.clone())?;
    if !truthy(interp, &contains)? {
        method(interp, &map, "__setitem__", &[alogger, Value::none()])?;
    }
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// setLoggerClass / getLoggerClass
// ---------------------------------------------------------------------------

fn validate_logger_class(interp: &mut Interpreter, klass: &Value) -> Result<()> {
    let logger_cls = global("Logger")?;
    let eq = interp.eval_binary(klass.clone(), BinaryOp::Eq, logger_cls.clone())?;
    if !truthy(interp, &eq)? && !issubclass(interp, klass, &logger_cls)? {
        let name = attr_str(interp, klass, "__name__")?;
        return Err(type_error(format!(
            "logger not derived from logging.Logger: {name}"
        )));
    }
    Ok(())
}

pub(super) fn set_logger_class(interp: &mut Interpreter, klass: Value) -> Result<Value> {
    validate_logger_class(interp, &klass)?;
    with_state_mut(|s| {
        s.logger_class = klass.clone();
    })?;
    set_mod_attr("_loggerClass", klass)?;
    Ok(Value::none())
}

pub(super) fn get_logger_class() -> Result<Value> {
    match mod_attr("_loggerClass")? {
        Some(v) => Ok(v),
        None => with_state(|s| s.logger_class.clone()),
    }
}

// ---------------------------------------------------------------------------
// Manager
// ---------------------------------------------------------------------------

pub(super) fn manager_init(
    interp: &mut Interpreter,
    self_val: &Value,
    rootnode: Value,
) -> Result<Value> {
    interp.assign_attr(self_val.clone(), "root", rootnode)?;
    interp.assign_attr(self_val.clone(), "disable", Value::int(0))?;
    interp.assign_attr(
        self_val.clone(),
        "emittedNoHandlerWarning",
        Value::bool_(false),
    )?;
    interp.assign_attr(
        self_val.clone(),
        "loggerDict",
        Value::dict(PyDict::default()),
    )?;
    interp.assign_attr(self_val.clone(), "loggerClass", Value::none())?;
    interp.assign_attr(self_val.clone(), "logRecordFactory", Value::none())?;
    Ok(Value::none())
}

pub(super) fn manager_get_disable(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    interp.get_attr(self_val, "_disable")
}

pub(super) fn manager_set_disable(
    interp: &mut Interpreter,
    self_val: &Value,
    value: &Value,
) -> Result<Value> {
    let checked = check_level(interp, value)?;
    interp.assign_attr(self_val.clone(), "_disable", checked)?;
    Ok(Value::none())
}

pub(super) fn manager_get_logger(
    interp: &mut Interpreter,
    self_val: &Value,
    name: Value,
) -> Result<Value> {
    if !is_str_value(interp, &name)? {
        return Err(type_error("A logger name must be a string"));
    }
    with_lock(interp, |interp| {
        let logger_dict = interp.get_attr(self_val, "loggerDict")?;
        let contains = interp.eval_binary(name.clone(), BinaryOp::In, logger_dict.clone())?;
        let rv = if truthy(interp, &contains)? {
            let existing = interp.eval_index(&logger_dict, name.clone())?;
            let ph_cls = global("PlaceHolder")?;
            if isinstance(interp, &existing, &ph_cls)? {
                let cls_attr = interp.get_attr(self_val, "loggerClass")?;
                let cls = if truthy(interp, &cls_attr)? {
                    cls_attr
                } else {
                    get_logger_class()?
                };
                let new_logger = call(interp, cls, std::slice::from_ref(&name))?;
                interp.assign_attr(new_logger.clone(), "manager", self_val.clone())?;
                method(
                    interp,
                    &logger_dict,
                    "__setitem__",
                    &[name, new_logger.clone()],
                )?;
                method(
                    interp,
                    self_val,
                    "_fixupChildren",
                    &[existing, new_logger.clone()],
                )?;
                method(
                    interp,
                    self_val,
                    "_fixupParents",
                    std::slice::from_ref(&new_logger),
                )?;
                new_logger
            } else {
                existing
            }
        } else {
            let cls_attr = interp.get_attr(self_val, "loggerClass")?;
            let cls = if truthy(interp, &cls_attr)? {
                cls_attr
            } else {
                get_logger_class()?
            };
            let new_logger = call(interp, cls, std::slice::from_ref(&name))?;
            interp.assign_attr(new_logger.clone(), "manager", self_val.clone())?;
            method(
                interp,
                &logger_dict,
                "__setitem__",
                &[name, new_logger.clone()],
            )?;
            method(
                interp,
                self_val,
                "_fixupParents",
                std::slice::from_ref(&new_logger),
            )?;
            new_logger
        };
        Ok(rv)
    })
}

pub(super) fn manager_set_logger_class(
    interp: &mut Interpreter,
    self_val: &Value,
    klass: Value,
) -> Result<Value> {
    validate_logger_class(interp, &klass)?;
    interp.assign_attr(self_val.clone(), "loggerClass", klass)?;
    Ok(Value::none())
}

pub(super) fn manager_set_log_record_factory(
    interp: &mut Interpreter,
    self_val: &Value,
    factory: Value,
) -> Result<Value> {
    interp.assign_attr(self_val.clone(), "logRecordFactory", factory)?;
    Ok(Value::none())
}

pub(super) fn manager_fixup_parents(
    interp: &mut Interpreter,
    self_val: &Value,
    alogger: &Value,
) -> Result<Value> {
    let name = attr_str(interp, alogger, "name")?;
    let logger_dict = interp.get_attr(self_val, "loggerDict")?;
    let logger_cls = global("Logger")?;
    let ph_cls = global("PlaceHolder")?;

    let mut rv: Option<Value> = None;
    let mut dot = name.rfind('.');
    while let Some(i) = dot {
        if i == 0 || rv.is_some() {
            break;
        }
        let substr = Value::string(&name[..i]);
        let contains = interp.eval_binary(substr.clone(), BinaryOp::In, logger_dict.clone())?;
        if !truthy(interp, &contains)? {
            let ph = call(interp, ph_cls.clone(), std::slice::from_ref(alogger))?;
            method(interp, &logger_dict, "__setitem__", &[substr, ph])?;
        } else {
            let obj = interp.eval_index(&logger_dict, substr)?;
            if isinstance(interp, &obj, &logger_cls)? {
                rv = Some(obj);
            } else {
                method(interp, &obj, "append", std::slice::from_ref(alogger))?;
            }
        }
        dot = if i >= 1 {
            name[..i - 1].rfind('.')
        } else {
            None
        };
    }

    let parent = match rv {
        Some(p) => p,
        None => interp.get_attr(self_val, "root")?,
    };
    interp.assign_attr(alogger.clone(), "parent", parent)?;
    Ok(Value::none())
}

pub(super) fn manager_fixup_children(
    interp: &mut Interpreter,
    ph: &Value,
    alogger: &Value,
) -> Result<Value> {
    let name = attr_str(interp, alogger, "name")?;
    let logger_map = interp.get_attr(ph, "loggerMap")?;
    let keys = method(interp, &logger_map, "keys", &[])?;
    let children = interp.collect_iterable(&keys)?;
    for c in children {
        let c_parent = interp.get_attr(&c, "parent")?;
        let c_parent_name = attr_str(interp, &c_parent, "name")?;
        if !c_parent_name.starts_with(&name) {
            interp.assign_attr(alogger.clone(), "parent", c_parent)?;
            interp.assign_attr(c, "parent", alogger.clone())?;
        }
    }
    Ok(Value::none())
}

pub(super) fn manager_clear_cache(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    with_lock(interp, |interp| {
        let logger_dict = interp.get_attr(self_val, "loggerDict")?;
        let values = method(interp, &logger_dict, "values", &[])?;
        let items = interp.collect_iterable(&values)?;
        let logger_cls = global("Logger")?;
        for item in items {
            if isinstance(interp, &item, &logger_cls)? {
                let cache = interp.get_attr(&item, "_cache")?;
                method(interp, &cache, "clear", &[])?;
            }
        }
        let root = interp.get_attr(self_val, "root")?;
        let root_cache = interp.get_attr(&root, "_cache")?;
        method(interp, &root_cache, "clear", &[])?;
        Ok(Value::none())
    })
}

// ---------------------------------------------------------------------------
// Logger
// ---------------------------------------------------------------------------

pub(super) fn logger_init(
    interp: &mut Interpreter,
    self_val: &Value,
    name: Value,
    level: &Value,
) -> Result<Value> {
    call_class_method(
        interp,
        "Filterer",
        "__init__",
        std::slice::from_ref(self_val),
        &[],
    )?;
    interp.assign_attr(self_val.clone(), "name", name)?;
    let checked = check_level(interp, level)?;
    interp.assign_attr(self_val.clone(), "level", checked)?;
    interp.assign_attr(self_val.clone(), "parent", Value::none())?;
    interp.assign_attr(self_val.clone(), "propagate", Value::bool_(true))?;
    interp.assign_attr(self_val.clone(), "handlers", Value::list(Vec::new()))?;
    interp.assign_attr(self_val.clone(), "disabled", Value::bool_(false))?;
    interp.assign_attr(self_val.clone(), "_cache", Value::dict(PyDict::default()))?;
    Ok(Value::none())
}

pub(super) fn logger_set_level(
    interp: &mut Interpreter,
    self_val: &Value,
    level: &Value,
) -> Result<Value> {
    let checked = check_level(interp, level)?;
    interp.assign_attr(self_val.clone(), "level", checked)?;
    let manager = interp.get_attr(self_val, "manager")?;
    method(interp, &manager, "_clear_cache", &[])?;
    Ok(Value::none())
}

fn logger_level_log(
    interp: &mut Interpreter,
    self_val: &Value,
    level: i64,
    msg: Value,
    args: &[Value],
    kwargs: &[(String, Value)],
) -> Result<Value> {
    let lvl = Value::int(level);
    let enabled = method(interp, self_val, "isEnabledFor", std::slice::from_ref(&lvl))?;
    if truthy(interp, &enabled)? {
        let args_tuple = Value::tuple(args.to_vec());
        method_expanded(interp, self_val, "_log", &[lvl, msg, args_tuple], kwargs)?;
    }
    Ok(Value::none())
}

pub(super) fn logger_debug(
    interp: &mut Interpreter,
    self_val: &Value,
    msg: Value,
    args: &[Value],
    kwargs: &[(String, Value)],
) -> Result<Value> {
    logger_level_log(interp, self_val, DEBUG, msg, args, kwargs)
}

pub(super) fn logger_info(
    interp: &mut Interpreter,
    self_val: &Value,
    msg: Value,
    args: &[Value],
    kwargs: &[(String, Value)],
) -> Result<Value> {
    logger_level_log(interp, self_val, INFO, msg, args, kwargs)
}

pub(super) fn logger_warning(
    interp: &mut Interpreter,
    self_val: &Value,
    msg: Value,
    args: &[Value],
    kwargs: &[(String, Value)],
) -> Result<Value> {
    logger_level_log(interp, self_val, WARNING, msg, args, kwargs)
}

pub(super) fn logger_warn(
    interp: &mut Interpreter,
    self_val: &Value,
    msg: Value,
    args: &[Value],
    kwargs: &[(String, Value)],
) -> Result<Value> {
    warn_deprecated(
        interp,
        "The 'warn' method is deprecated, use 'warning' instead",
    )?;
    let mut pos = Vec::with_capacity(args.len() + 1);
    pos.push(msg);
    pos.extend(args.iter().cloned());
    method_expanded(interp, self_val, "warning", &pos, kwargs)
}

pub(super) fn logger_error(
    interp: &mut Interpreter,
    self_val: &Value,
    msg: Value,
    args: &[Value],
    kwargs: &[(String, Value)],
) -> Result<Value> {
    logger_level_log(interp, self_val, ERROR, msg, args, kwargs)
}

pub(super) fn logger_exception(
    interp: &mut Interpreter,
    self_val: &Value,
    msg: Value,
    args: &[Value],
    exc_info: Value,
    kwargs: &[(String, Value)],
) -> Result<Value> {
    let mut pos = Vec::with_capacity(args.len() + 1);
    pos.push(msg);
    pos.extend(args.iter().cloned());
    let mut kw = Vec::with_capacity(kwargs.len() + 1);
    kw.push(("exc_info".to_string(), exc_info));
    kw.extend(kwargs.iter().cloned());
    method_expanded(interp, self_val, "error", &pos, &kw)
}

pub(super) fn logger_critical(
    interp: &mut Interpreter,
    self_val: &Value,
    msg: Value,
    args: &[Value],
    kwargs: &[(String, Value)],
) -> Result<Value> {
    logger_level_log(interp, self_val, CRITICAL, msg, args, kwargs)
}

pub(super) fn logger_fatal(
    interp: &mut Interpreter,
    self_val: &Value,
    msg: Value,
    args: &[Value],
    kwargs: &[(String, Value)],
) -> Result<Value> {
    let mut pos = Vec::with_capacity(args.len() + 1);
    pos.push(msg);
    pos.extend(args.iter().cloned());
    method_expanded(interp, self_val, "critical", &pos, kwargs)
}

pub(super) fn logger_log(
    interp: &mut Interpreter,
    self_val: &Value,
    level: Value,
    msg: Value,
    args: &[Value],
    kwargs: &[(String, Value)],
) -> Result<Value> {
    if !is_int_value(interp, &level)? {
        if mod_bool(interp, "raiseExceptions", true)? {
            return Err(type_error("level must be an integer"));
        }
        return Ok(Value::none());
    }
    let enabled = method(
        interp,
        self_val,
        "isEnabledFor",
        std::slice::from_ref(&level),
    )?;
    if truthy(interp, &enabled)? {
        let args_tuple = Value::tuple(args.to_vec());
        method_expanded(interp, self_val, "_log", &[level, msg, args_tuple], kwargs)?;
    }
    Ok(Value::none())
}

pub(super) fn logger_find_caller(
    interp: &mut Interpreter,
    stack_info: bool,
    stacklevel: i64,
) -> Result<Value> {
    let cf_fn = global("currentframe")?;
    let mut f = call(interp, cf_fn, &[])?;
    if f.is_none() {
        return Ok(Value::tuple(vec![
            Value::string("(unknown file)"),
            Value::int(0),
            Value::string("(unknown function)"),
            Value::none(),
        ]));
    }

    // Native `logging` functions push no Python frame, so `currentframe()`
    // already returns the innermost Python caller frame (depth 0).
    let mut depth: i64 = 0;
    if stacklevel > 0 {
        let mut remaining = stacklevel;
        loop {
            if !is_internal_frame(interp, &f)? {
                remaining -= 1;
                if remaining <= 0 {
                    break;
                }
            }
            let next_f = interp.get_attr(&f, "f_back")?;
            if next_f.is_none() {
                break;
            }
            f = next_f;
            depth += 1;
        }
    }

    let lineno_val = interp.get_attr(&f, "f_lineno")?;
    if matches!(lineno_val.kind(), ValueKind::Int(0)) && depth > 0 {
        let sys = interp.load_module("sys")?;
        if let Some(getframe) = getattr_opt(interp, &sys, "_getframe")?
            && let Ok(f2) = call(interp, getframe, &[Value::int(depth)])
        {
            let co1 = interp.get_attr(&f, "f_code")?;
            let co2 = interp.get_attr(&f2, "f_code")?;
            let fn1 = attr_str(interp, &co1, "co_filename")?;
            let fn2 = attr_str(interp, &co2, "co_filename")?;
            let nm1 = attr_str(interp, &co1, "co_name")?;
            let nm2 = attr_str(interp, &co2, "co_name")?;
            let l2 = interp.get_attr(&f2, "f_lineno")?;
            if fn1 == fn2 && nm1 == nm2 && truthy(interp, &l2)? {
                f = f2;
            }
        }
    }

    let co = interp.get_attr(&f, "f_code")?;
    let co_filename = interp.get_attr(&co, "co_filename")?;
    let f_lineno = interp.get_attr(&f, "f_lineno")?;
    let co_name = interp.get_attr(&co, "co_name")?;

    let sinfo = if stack_info {
        let io_mod = interp.load_module("io")?;
        let sio_cls = interp.get_attr(&io_mod, "StringIO")?;
        let sio = call(interp, sio_cls, &[])?;
        method(
            interp,
            &sio,
            "write",
            &[Value::string("Stack (most recent call last):\n")],
        )?;
        let tb_mod = interp.load_module("traceback")?;
        let print_stack = interp.get_attr(&tb_mod, "print_stack")?;
        call_kw(interp, print_stack, &[f], &[("file", sio.clone())])?;
        let raw = method(interp, &sio, "getvalue", &[])?;
        let _ = method(interp, &sio, "close", &[]);
        let mut s = str_text(interp, &raw)?;
        if s.ends_with('\n') {
            s.pop();
        }
        Value::string(s)
    } else {
        Value::none()
    };

    Ok(Value::tuple(vec![co_filename, f_lineno, co_name, sinfo]))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn logger_make_record(
    interp: &mut Interpreter,
    name: Value,
    level: Value,
    fn_val: Value,
    lno: Value,
    msg: Value,
    args: Value,
    exc_info: Value,
    func: Value,
    extra: Value,
    sinfo: Value,
) -> Result<Value> {
    let factory = get_log_record_factory()?;
    let rv = call(
        interp,
        factory,
        &[name, level, fn_val, lno, msg, args, exc_info, func, sinfo],
    )?;
    if !extra.is_none() {
        let rv_dict = interp.get_attr(&rv, "__dict__")?;
        let keys = interp.collect_iterable(&extra)?;
        for key in keys {
            let is_reserved =
                matches!(key.kind(), ValueKind::Str(s) if s == "message" || s == "asctime");
            let in_dict_val = interp.eval_binary(key.clone(), BinaryOp::In, rv_dict.clone())?;
            let in_dict = truthy(interp, &in_dict_val)?;
            if is_reserved || in_dict {
                let r = repr_of(interp, &key)?;
                return Err(PyError::named(
                    "KeyError",
                    format!("Attempt to overwrite {r} in LogRecord"),
                ));
            }
            let val = interp.eval_index(&extra, key.clone())?;
            method(interp, &rv_dict, "__setitem__", &[key, val])?;
        }
    }
    Ok(rv)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn logger_internal_log(
    interp: &mut Interpreter,
    self_val: &Value,
    level: Value,
    msg: Value,
    args: Value,
    mut exc_info: Value,
    extra: Value,
    stack_info: bool,
    stacklevel: i64,
) -> Result<Value> {
    let has_srcfile = match mod_attr("_srcfile")? {
        Some(v) => truthy(interp, &v)?,
        None => true,
    };
    let (fn_val, lno, func, sinfo) = if has_srcfile {
        match method(
            interp,
            self_val,
            "findCaller",
            &[Value::bool_(stack_info), Value::int(stacklevel)],
        ) {
            Ok(tup) => (
                interp.eval_index(&tup, Value::int(0))?,
                interp.eval_index(&tup, Value::int(1))?,
                interp.eval_index(&tup, Value::int(2))?,
                interp.eval_index(&tup, Value::int(3))?,
            ),
            Err(err) if is_exception_match(interp, &err, "ValueError") => (
                Value::string("(unknown file)"),
                Value::int(0),
                Value::string("(unknown function)"),
                Value::none(),
            ),
            Err(err) => return Err(err),
        }
    } else {
        (
            Value::string("(unknown file)"),
            Value::int(0),
            Value::string("(unknown function)"),
            Value::none(),
        )
    };

    if truthy(interp, &exc_info)? {
        let base_exc = lookup_exc_class("BaseException")
            .map(Value::py_class)
            .ok_or_else(|| PyError::runtime("BaseException missing".into()))?;
        let tuple_cls = crate::interpreter::primitive_class_by_name("tuple")
            .map(Value::py_class)
            .ok_or_else(|| PyError::runtime("tuple class missing".into()))?;
        if isinstance(interp, &exc_info, &base_exc)? {
            let exc_type = call(
                interp,
                Value::builtin_function("type"),
                std::slice::from_ref(&exc_info),
            )?;
            let exc_tb = interp.get_attr(&exc_info, "__traceback__")?;
            exc_info = Value::tuple(vec![exc_type, exc_info, exc_tb]);
        } else if !isinstance(interp, &exc_info, &tuple_cls)? {
            let sys = interp.load_module("sys")?;
            exc_info = method(interp, &sys, "exc_info", &[])?;
        }
    }

    let name = interp.get_attr(self_val, "name")?;
    let record = method(
        interp,
        self_val,
        "makeRecord",
        &[
            name, level, fn_val, lno, msg, args, exc_info, func, extra, sinfo,
        ],
    )?;
    method(interp, self_val, "handle", &[record])?;
    Ok(Value::none())
}

pub(super) fn logger_handle(
    interp: &mut Interpreter,
    self_val: &Value,
    record: Value,
) -> Result<Value> {
    if attr_truthy(interp, self_val, "disabled")? {
        return Ok(Value::none());
    }
    let maybe_record = method(interp, self_val, "filter", std::slice::from_ref(&record))?;
    if !truthy(interp, &maybe_record)? {
        return Ok(Value::none());
    }
    let log_record_cls = global("LogRecord")?;
    let rec = if isinstance(interp, &maybe_record, &log_record_cls)? {
        maybe_record
    } else {
        record
    };
    method(interp, self_val, "callHandlers", &[rec])?;
    Ok(Value::none())
}

pub(super) fn logger_add_handler(
    interp: &mut Interpreter,
    self_val: &Value,
    hdlr: Value,
) -> Result<Value> {
    with_lock(interp, |interp| {
        let handlers = interp.get_attr(self_val, "handlers")?;
        let contains = interp.eval_binary(hdlr.clone(), BinaryOp::In, handlers.clone())?;
        if !truthy(interp, &contains)? {
            method(interp, &handlers, "append", &[hdlr])?;
        }
        Ok(Value::none())
    })
}

pub(super) fn logger_remove_handler(
    interp: &mut Interpreter,
    self_val: &Value,
    hdlr: Value,
) -> Result<Value> {
    with_lock(interp, |interp| {
        let handlers = interp.get_attr(self_val, "handlers")?;
        let contains = interp.eval_binary(hdlr.clone(), BinaryOp::In, handlers.clone())?;
        if truthy(interp, &contains)? {
            method(interp, &handlers, "remove", &[hdlr])?;
        }
        Ok(Value::none())
    })
}

pub(super) fn logger_has_handlers(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let mut c = self_val.clone();
    while truthy(interp, &c)? {
        let handlers = interp.get_attr(&c, "handlers")?;
        if truthy(interp, &handlers)? {
            return Ok(Value::bool_(true));
        }
        let propagate = interp.get_attr(&c, "propagate")?;
        if !truthy(interp, &propagate)? {
            break;
        }
        c = interp.get_attr(&c, "parent")?;
    }
    Ok(Value::bool_(false))
}

pub(super) fn logger_call_handlers(
    interp: &mut Interpreter,
    self_val: &Value,
    record: &Value,
) -> Result<Value> {
    let rec_levelno = interp.get_attr(record, "levelno")?;
    let mut c = self_val.clone();
    let mut found = 0usize;
    while truthy(interp, &c)? {
        let handlers = interp.get_attr(&c, "handlers")?;
        let h_items = interp.collect_iterable(&handlers)?;
        for hdlr in h_items {
            found += 1;
            let h_level = interp.get_attr(&hdlr, "level")?;
            let ge = interp.eval_binary(rec_levelno.clone(), BinaryOp::Ge, h_level)?;
            if truthy(interp, &ge)? {
                method(interp, &hdlr, "handle", std::slice::from_ref(record))?;
            }
        }
        let propagate = interp.get_attr(&c, "propagate")?;
        if !truthy(interp, &propagate)? {
            break;
        }
        c = interp.get_attr(&c, "parent")?;
    }

    if found == 0 {
        let lr = match mod_attr("lastResort")? {
            Some(v) => v,
            None => with_state(|s| s.default_last_resort.clone())?,
        };
        if truthy(interp, &lr)? {
            let lr_level = interp.get_attr(&lr, "level")?;
            let ge = interp.eval_binary(rec_levelno, BinaryOp::Ge, lr_level)?;
            if truthy(interp, &ge)? {
                method(interp, &lr, "handle", std::slice::from_ref(record))?;
            }
        } else if mod_bool(interp, "raiseExceptions", true)? {
            let manager = interp.get_attr(self_val, "manager")?;
            let emitted = attr_truthy(interp, &manager, "emittedNoHandlerWarning")?;
            if !emitted {
                let sys = interp.load_module("sys")?;
                let stderr = interp.get_attr(&sys, "stderr")?;
                let name = attr_str(interp, self_val, "name")?;
                method(
                    interp,
                    &stderr,
                    "write",
                    &[Value::string(format!(
                        "No handlers could be found for logger \"{name}\"\n"
                    ))],
                )?;
                interp.assign_attr(manager, "emittedNoHandlerWarning", Value::bool_(true))?;
            }
        }
    }
    Ok(Value::none())
}

pub(super) fn logger_get_effective_level(
    interp: &mut Interpreter,
    self_val: &Value,
) -> Result<Value> {
    let mut logger = self_val.clone();
    while truthy(interp, &logger)? {
        let level = interp.get_attr(&logger, "level")?;
        if truthy(interp, &level)? {
            return Ok(level);
        }
        logger = interp.get_attr(&logger, "parent")?;
    }
    Ok(Value::int(NOTSET))
}

pub(super) fn logger_is_enabled_for(
    interp: &mut Interpreter,
    self_val: &Value,
    level: &Value,
) -> Result<Value> {
    if attr_truthy(interp, self_val, "disabled")? {
        return Ok(Value::bool_(false));
    }
    let cache = interp.get_attr(self_val, "_cache")?;
    match interp.eval_index(&cache, level.clone()) {
        Ok(v) => Ok(v),
        Err(err) if is_exception_match(interp, &err, "KeyError") => with_lock(interp, |interp| {
            let manager = interp.get_attr(self_val, "manager")?;
            let disable = interp.get_attr(&manager, "disable")?;
            let ge_disable = interp.eval_binary(disable, BinaryOp::Ge, level.clone())?;
            let is_enabled = if truthy(interp, &ge_disable)? {
                false
            } else {
                let eff = method(interp, self_val, "getEffectiveLevel", &[])?;
                let ge_eff = interp.eval_binary(level.clone(), BinaryOp::Ge, eff)?;
                truthy(interp, &ge_eff)?
            };
            let val = Value::bool_(is_enabled);
            method(interp, &cache, "__setitem__", &[level.clone(), val.clone()])?;
            Ok(val)
        }),
        Err(err) => Err(err),
    }
}

pub(super) fn logger_get_child(
    interp: &mut Interpreter,
    self_val: &Value,
    suffix: Value,
) -> Result<Value> {
    let root = interp.get_attr(self_val, "root")?;
    let full_suffix = if !values_are_identical(&root, self_val) {
        let name = attr_str(interp, self_val, "name")?;
        let suf = str_text(interp, &suffix)?;
        Value::string(format!("{name}.{suf}"))
    } else {
        suffix
    };
    let manager = interp.get_attr(self_val, "manager")?;
    method(interp, &manager, "getLogger", &[full_suffix])
}

fn hierlevel(interp: &mut Interpreter, logger: &Value) -> Result<usize> {
    let manager = interp.get_attr(logger, "manager")?;
    let root = interp.get_attr(&manager, "root")?;
    if values_are_identical(logger, &root) {
        return Ok(0);
    }
    let name = attr_str(interp, logger, "name")?;
    Ok(1 + name.matches('.').count())
}

pub(super) fn logger_get_children(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let manager = interp.get_attr(self_val, "manager")?;
    let logger_dict = interp.get_attr(&manager, "loggerDict")?;
    let logger_cls = global("Logger")?;
    with_lock(interp, |interp| {
        let vals = method(interp, &logger_dict, "values", &[])?;
        let items = interp.collect_iterable(&vals)?;
        let self_level = hierlevel(interp, self_val)?;
        let mut children = Vec::new();
        for item in items {
            if isinstance(interp, &item, &logger_cls)? {
                let parent = interp.get_attr(&item, "parent")?;
                if values_are_identical(&parent, self_val)
                    && hierlevel(interp, &item)? == 1 + self_level
                {
                    children.push(item);
                }
            }
        }
        call(
            interp,
            Value::builtin_function("set"),
            &[Value::list(children)],
        )
    })
}

pub(super) fn logger_repr(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let eff = method(interp, self_val, "getEffectiveLevel", &[])?;
    let level_name = get_level_name(interp, &eff)?;
    let level = str_text(interp, &level_name)?;
    let cls_name = class_name_of(interp, self_val)?;
    let name = attr_str(interp, self_val, "name")?;
    Ok(Value::string(format!("<{cls_name} {name} ({level})>")))
}

pub(super) fn logger_reduce(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let get_logger_fn = global("getLogger")?;
    let name = interp.get_attr(self_val, "name")?;
    let looked_up = call(interp, get_logger_fn.clone(), std::slice::from_ref(&name))?;
    if !values_are_identical(&looked_up, self_val) {
        let pickle_mod = interp.load_module("pickle")?;
        let pickling_err = interp.get_attr(&pickle_mod, "PicklingError")?;
        let exc = call(
            interp,
            pickling_err,
            &[Value::string("logger cannot be pickled")],
        )?;
        return Err(PyError::raised(exc));
    }
    Ok(Value::tuple(vec![get_logger_fn, Value::tuple(vec![name])]))
}

// ---------------------------------------------------------------------------
// RootLogger
// ---------------------------------------------------------------------------

pub(super) fn root_logger_init(
    interp: &mut Interpreter,
    self_val: &Value,
    level: Value,
) -> Result<Value> {
    call_class_method(
        interp,
        "Logger",
        "__init__",
        &[self_val.clone(), Value::string("root"), level],
        &[],
    )?;
    Ok(Value::none())
}

pub(super) fn root_logger_reduce() -> Result<Value> {
    let get_logger_fn = global("getLogger")?;
    Ok(Value::tuple(vec![get_logger_fn, Value::tuple(Vec::new())]))
}

// ---------------------------------------------------------------------------
// getLogger
// ---------------------------------------------------------------------------

pub(super) fn get_logger(interp: &mut Interpreter, name: Value) -> Result<Value> {
    let r = match mod_attr("root")? {
        Some(v) => v,
        None => with_state(|s| s.root.clone())?,
    };
    if !truthy(interp, &name)? {
        return Ok(r);
    }
    if is_str_value(interp, &name)? {
        let r_name = interp.get_attr(&r, "name")?;
        let eq = interp.eval_binary(name.clone(), BinaryOp::Eq, r_name)?;
        if truthy(interp, &eq)? {
            return Ok(r);
        }
    }
    let logger_cls = global("Logger")?;
    let manager = interp.get_attr(&logger_cls, "manager")?;
    method(interp, &manager, "getLogger", &[name])
}

// ---------------------------------------------------------------------------
// LoggerAdapter
// ---------------------------------------------------------------------------

pub(super) fn logger_adapter_init(
    interp: &mut Interpreter,
    self_val: &Value,
    logger: Value,
    extra: Value,
) -> Result<Value> {
    interp.assign_attr(self_val.clone(), "logger", logger)?;
    interp.assign_attr(self_val.clone(), "extra", extra)?;
    Ok(Value::none())
}

pub(super) fn logger_adapter_process(
    interp: &mut Interpreter,
    self_val: &Value,
    msg: Value,
    kwargs: Value,
) -> Result<Value> {
    let extra = interp.get_attr(self_val, "extra")?;
    method(
        interp,
        &kwargs,
        "__setitem__",
        &[Value::string("extra"), extra],
    )?;
    Ok(Value::tuple(vec![msg, kwargs]))
}

fn logger_adapter_delegate_log(
    interp: &mut Interpreter,
    self_val: &Value,
    level: i64,
    msg: Value,
    args: &[Value],
    kwargs: &[(String, Value)],
) -> Result<Value> {
    let mut pos = Vec::with_capacity(args.len() + 2);
    pos.push(Value::int(level));
    pos.push(msg);
    pos.extend(args.iter().cloned());
    method_expanded(interp, self_val, "log", &pos, kwargs)
}

pub(super) fn logger_adapter_debug(
    interp: &mut Interpreter,
    self_val: &Value,
    msg: Value,
    args: &[Value],
    kwargs: &[(String, Value)],
) -> Result<Value> {
    logger_adapter_delegate_log(interp, self_val, DEBUG, msg, args, kwargs)
}

pub(super) fn logger_adapter_info(
    interp: &mut Interpreter,
    self_val: &Value,
    msg: Value,
    args: &[Value],
    kwargs: &[(String, Value)],
) -> Result<Value> {
    logger_adapter_delegate_log(interp, self_val, INFO, msg, args, kwargs)
}

pub(super) fn logger_adapter_warning(
    interp: &mut Interpreter,
    self_val: &Value,
    msg: Value,
    args: &[Value],
    kwargs: &[(String, Value)],
) -> Result<Value> {
    logger_adapter_delegate_log(interp, self_val, WARNING, msg, args, kwargs)
}

pub(super) fn logger_adapter_warn(
    interp: &mut Interpreter,
    self_val: &Value,
    msg: Value,
    args: &[Value],
    kwargs: &[(String, Value)],
) -> Result<Value> {
    warn_deprecated(
        interp,
        "The 'warn' method is deprecated, use 'warning' instead",
    )?;
    let mut pos = Vec::with_capacity(args.len() + 1);
    pos.push(msg);
    pos.extend(args.iter().cloned());
    method_expanded(interp, self_val, "warning", &pos, kwargs)
}

pub(super) fn logger_adapter_error(
    interp: &mut Interpreter,
    self_val: &Value,
    msg: Value,
    args: &[Value],
    kwargs: &[(String, Value)],
) -> Result<Value> {
    logger_adapter_delegate_log(interp, self_val, ERROR, msg, args, kwargs)
}

pub(super) fn logger_adapter_exception(
    interp: &mut Interpreter,
    self_val: &Value,
    msg: Value,
    args: &[Value],
    exc_info: Value,
    kwargs: &[(String, Value)],
) -> Result<Value> {
    let mut kw = Vec::with_capacity(kwargs.len() + 1);
    kw.push(("exc_info".to_string(), exc_info));
    kw.extend(kwargs.iter().cloned());
    logger_adapter_delegate_log(interp, self_val, ERROR, msg, args, &kw)
}

pub(super) fn logger_adapter_critical(
    interp: &mut Interpreter,
    self_val: &Value,
    msg: Value,
    args: &[Value],
    kwargs: &[(String, Value)],
) -> Result<Value> {
    logger_adapter_delegate_log(interp, self_val, CRITICAL, msg, args, kwargs)
}

pub(super) fn logger_adapter_log(
    interp: &mut Interpreter,
    self_val: &Value,
    level: Value,
    msg: Value,
    args: &[Value],
    kwargs: &[(String, Value)],
) -> Result<Value> {
    let enabled = method(
        interp,
        self_val,
        "isEnabledFor",
        std::slice::from_ref(&level),
    )?;
    if truthy(interp, &enabled)? {
        let kw_dict = Value::dict(PyDict::default());
        for (k, v) in kwargs {
            method(
                interp,
                &kw_dict,
                "__setitem__",
                &[Value::string(k), v.clone()],
            )?;
        }
        let processed = method(interp, self_val, "process", &[msg, kw_dict])?;
        let new_msg = interp.eval_index(&processed, Value::int(0))?;
        let new_kw_dict = interp.eval_index(&processed, Value::int(1))?;

        let items = method(interp, &new_kw_dict, "items", &[])?;
        let pairs = interp.collect_iterable(&items)?;
        let mut new_kw = Vec::with_capacity(pairs.len());
        for pair in pairs {
            let k = interp.eval_index(&pair, Value::int(0))?;
            let v = interp.eval_index(&pair, Value::int(1))?;
            new_kw.push((str_text(interp, &k)?, v));
        }

        let logger = interp.get_attr(self_val, "logger")?;
        let mut pos = Vec::with_capacity(args.len() + 2);
        pos.push(level);
        pos.push(new_msg);
        pos.extend(args.iter().cloned());
        method_expanded(interp, &logger, "log", &pos, &new_kw)?;
    }
    Ok(Value::none())
}

pub(super) fn logger_adapter_is_enabled_for(
    interp: &mut Interpreter,
    self_val: &Value,
    level: Value,
) -> Result<Value> {
    let logger = interp.get_attr(self_val, "logger")?;
    method(interp, &logger, "isEnabledFor", &[level])
}

pub(super) fn logger_adapter_set_level(
    interp: &mut Interpreter,
    self_val: &Value,
    level: Value,
) -> Result<Value> {
    let logger = interp.get_attr(self_val, "logger")?;
    method(interp, &logger, "setLevel", &[level])
}

pub(super) fn logger_adapter_get_effective_level(
    interp: &mut Interpreter,
    self_val: &Value,
) -> Result<Value> {
    let logger = interp.get_attr(self_val, "logger")?;
    method(interp, &logger, "getEffectiveLevel", &[])
}

pub(super) fn logger_adapter_has_handlers(
    interp: &mut Interpreter,
    self_val: &Value,
) -> Result<Value> {
    let logger = interp.get_attr(self_val, "logger")?;
    method(interp, &logger, "hasHandlers", &[])
}

pub(super) fn logger_adapter_internal_log(
    interp: &mut Interpreter,
    self_val: &Value,
    level: Value,
    msg: Value,
    args: Value,
    kwargs: &[(String, Value)],
) -> Result<Value> {
    let logger = interp.get_attr(self_val, "logger")?;
    method_expanded(interp, &logger, "_log", &[level, msg, args], kwargs)
}

pub(super) fn logger_adapter_get_manager(
    interp: &mut Interpreter,
    self_val: &Value,
) -> Result<Value> {
    let logger = interp.get_attr(self_val, "logger")?;
    interp.get_attr(&logger, "manager")
}

pub(super) fn logger_adapter_set_manager(
    interp: &mut Interpreter,
    self_val: &Value,
    value: Value,
) -> Result<Value> {
    let logger = interp.get_attr(self_val, "logger")?;
    interp.assign_attr(logger, "manager", value)?;
    Ok(Value::none())
}

pub(super) fn logger_adapter_get_name(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let logger = interp.get_attr(self_val, "logger")?;
    interp.get_attr(&logger, "name")
}

pub(super) fn logger_adapter_repr(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let logger = interp.get_attr(self_val, "logger")?;
    let eff = method(interp, &logger, "getEffectiveLevel", &[])?;
    let level_name = get_level_name(interp, &eff)?;
    let level = str_text(interp, &level_name)?;
    let cls_name = class_name_of(interp, self_val)?;
    let name = attr_str(interp, &logger, "name")?;
    Ok(Value::string(format!("<{cls_name} {name} ({level})>")))
}
