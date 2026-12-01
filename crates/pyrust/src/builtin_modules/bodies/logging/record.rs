//! `LogRecord`, `setLogRecordFactory`, `getLogRecordFactory`, and `makeLogRecord`.

use crate::ast::BinaryOp;
use crate::error::Result;
use crate::interpreter::Interpreter;
use crate::value::{Value, ValueKind};

use super::support::{
    attr_str, call, get_level_name, get_sys_module, getattr_opt, global, is_exception_match,
    isinstance, method, mod_attr, mod_bool, set_mod_attr, truthy, with_state, with_state_mut,
};

fn value_as_f64(v: &Value) -> Option<f64> {
    match v.kind() {
        ValueKind::Float(f) => Some(f),
        ValueKind::Int(n) => Some(n as f64),
        ValueKind::Bool(b) => Some(if b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

fn current_time_f64(interp: &mut Interpreter) -> Result<f64> {
    let time_mod = interp.load_module("time")?;
    let time_fn = interp.get_attr(&time_mod, "time")?;
    let t = call(interp, time_fn, &[])?;
    Ok(value_as_f64(&t).unwrap_or(0.0))
}

fn is_mapping(interp: &mut Interpreter, v: &Value) -> Result<bool> {
    if matches!(v.kind(), ValueKind::Dict(_)) {
        return Ok(true);
    }
    let collections_abc = interp.load_module("collections.abc")?;
    let mapping_cls = interp.get_attr(&collections_abc, "Mapping")?;
    isinstance(interp, v, &mapping_cls)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn log_record_init(
    interp: &mut Interpreter,
    self_val: &Value,
    name: Value,
    level: Value,
    pathname: Value,
    lineno: Value,
    msg: Value,
    mut args: Value,
    exc_info: Value,
    func: Value,
    sinfo: Value,
) -> Result<Value> {
    let ct = current_time_f64(interp)?;
    interp.assign_attr(self_val.clone(), "name", name)?;
    interp.assign_attr(self_val.clone(), "msg", msg)?;

    // Unwrap single non-empty Mapping argument: `logger.info("%(a)s", {"a": 1})`.
    if truthy(interp, &args)? {
        let len_val = call(
            interp,
            Value::builtin_function("len"),
            std::slice::from_ref(&args),
        );
        if let Ok(lv) = len_val
            && matches!(lv.kind(), ValueKind::Int(1))
        {
            let first = interp.eval_index(&args, Value::int(0))?;
            if is_mapping(interp, &first)? && truthy(interp, &first)? {
                args = first;
            }
        }
    }
    interp.assign_attr(self_val.clone(), "args", args)?;

    let levelname = get_level_name(interp, &level)?;
    interp.assign_attr(self_val.clone(), "levelname", levelname)?;
    interp.assign_attr(self_val.clone(), "levelno", level)?;
    interp.assign_attr(self_val.clone(), "pathname", pathname.clone())?;

    // Derive `filename` and `module` from `pathname`.
    let os = interp.load_module("os")?;
    let os_path = interp.get_attr(&os, "path")?;
    let path_res = (|| -> Result<(Value, Value)> {
        let filename = method(
            interp,
            &os_path,
            "basename",
            std::slice::from_ref(&pathname),
        )?;
        let split = method(
            interp,
            &os_path,
            "splitext",
            std::slice::from_ref(&filename),
        )?;
        let module = interp.eval_index(&split, Value::int(0))?;
        Ok((filename, module))
    })();
    match path_res {
        Ok((filename, module)) => {
            interp.assign_attr(self_val.clone(), "filename", filename)?;
            interp.assign_attr(self_val.clone(), "module", module)?;
        }
        Err(err)
            if is_exception_match(interp, &err, "TypeError")
                || is_exception_match(interp, &err, "ValueError")
                || is_exception_match(interp, &err, "AttributeError") =>
        {
            interp.assign_attr(self_val.clone(), "filename", pathname)?;
            interp.assign_attr(self_val.clone(), "module", Value::string("Unknown module"))?;
        }
        Err(err) => return Err(err),
    }

    interp.assign_attr(self_val.clone(), "exc_info", exc_info)?;
    interp.assign_attr(self_val.clone(), "exc_text", Value::none())?;
    interp.assign_attr(self_val.clone(), "stack_info", sinfo)?;
    interp.assign_attr(self_val.clone(), "lineno", lineno)?;
    interp.assign_attr(self_val.clone(), "funcName", func)?;
    interp.assign_attr(self_val.clone(), "created", Value::float(ct))?;
    let msecs = ((ct - ct.trunc()) * 1000.0).trunc() + 0.0;
    interp.assign_attr(self_val.clone(), "msecs", Value::float(msecs))?;

    let start_time = match mod_attr("_startTime")? {
        Some(v) => value_as_f64(&v).unwrap_or_else(|| with_state(|s| s.start_time).unwrap_or(ct)),
        None => with_state(|s| s.start_time)?,
    };
    interp.assign_attr(
        self_val.clone(),
        "relativeCreated",
        Value::float((ct - start_time) * 1000.0),
    )?;

    if mod_bool(interp, "logThreads", true)? {
        let mut thread_id = Value::int(1);
        let mut thread_name = Value::string("MainThread");
        if let Some(threading_mod) = get_sys_module(interp, "threading")? {
            if let Ok(get_ident) = interp.get_attr(&threading_mod, "get_ident")
                && let Ok(tid) = call(interp, get_ident, &[])
            {
                thread_id = tid;
            }
            if let Ok(cur_thread) = interp.get_attr(&threading_mod, "current_thread")
                && let Ok(t) = call(interp, cur_thread, &[])
                && let Ok(name) = interp.get_attr(&t, "name")
            {
                thread_name = name;
            }
        }
        interp.assign_attr(self_val.clone(), "thread", thread_id)?;
        interp.assign_attr(self_val.clone(), "threadName", thread_name)?;
    } else {
        interp.assign_attr(self_val.clone(), "thread", Value::none())?;
        interp.assign_attr(self_val.clone(), "threadName", Value::none())?;
    }

    if !mod_bool(interp, "logMultiprocessing", true)? {
        interp.assign_attr(self_val.clone(), "processName", Value::none())?;
    } else {
        let mut proc_name = Value::string("MainProcess");
        if let Some(mp_mod) = get_sys_module(interp, "multiprocessing")?
            && let Ok(cur_proc) = interp.get_attr(&mp_mod, "current_process")
            && let Ok(p) = call(interp, cur_proc, &[])
            && let Ok(name) = interp.get_attr(&p, "name")
        {
            proc_name = name;
        }
        interp.assign_attr(self_val.clone(), "processName", proc_name)?;
    }

    if mod_bool(interp, "logProcesses", true)?
        && let Some(getpid) = getattr_opt(interp, &os, "getpid")?
    {
        let pid = call(interp, getpid, &[])?;
        interp.assign_attr(self_val.clone(), "process", pid)?;
    } else {
        interp.assign_attr(self_val.clone(), "process", Value::none())?;
    }

    let mut task_name = Value::none();
    if mod_bool(interp, "logAsyncioTasks", true)?
        && let Some(asyncio_mod) = get_sys_module(interp, "asyncio")?
        && let Ok(cur_task) = interp.get_attr(&asyncio_mod, "current_task")
        && let Ok(task) = call(interp, cur_task, &[])
        && !task.is_none()
        && let Ok(tname) = method(interp, &task, "get_name", &[])
    {
        task_name = tname;
    }
    interp.assign_attr(self_val.clone(), "taskName", task_name)?;

    Ok(Value::none())
}

pub(super) fn log_record_repr(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let name = attr_str(interp, self_val, "name")?;
    let levelno = attr_str(interp, self_val, "levelno")?;
    let pathname = attr_str(interp, self_val, "pathname")?;
    let lineno = attr_str(interp, self_val, "lineno")?;
    let msg = attr_str(interp, self_val, "msg")?;
    Ok(Value::string(format!(
        "<LogRecord: {name}, {levelno}, {pathname}, {lineno}, \"{msg}\">"
    )))
}

pub(super) fn log_record_get_message(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let raw_msg = interp.get_attr(self_val, "msg")?;
    let mut msg = call(interp, Value::builtin_function("str"), &[raw_msg])?;
    let args = interp.get_attr(self_val, "args")?;
    if truthy(interp, &args)? {
        msg = interp.eval_binary(msg, BinaryOp::Mod, args)?;
    }
    Ok(msg)
}

pub(super) fn set_log_record_factory(factory: Value) -> Result<Value> {
    with_state_mut(|s| {
        s.log_record_factory = factory.clone();
    })?;
    set_mod_attr("_logRecordFactory", factory)?;
    Ok(Value::none())
}

pub(super) fn get_log_record_factory() -> Result<Value> {
    match mod_attr("_logRecordFactory")? {
        Some(v) => Ok(v),
        None => with_state(|s| s.log_record_factory.clone()),
    }
}

pub(super) fn make_log_record(interp: &mut Interpreter, dict_val: Value) -> Result<Value> {
    let factory = get_log_record_factory().or_else(|_| global("LogRecord"))?;
    let rv = call(
        interp,
        factory,
        &[
            Value::none(),
            Value::none(),
            Value::string(""),
            Value::int(0),
            Value::string(""),
            Value::tuple(Vec::new()),
            Value::none(),
            Value::none(),
        ],
    )?;
    let rv_dict = interp.get_attr(&rv, "__dict__")?;
    method(interp, &rv_dict, "update", &[dict_val])?;
    Ok(rv)
}
