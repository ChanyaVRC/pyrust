//! Shared constants, per-interpreter `gil_local!` state, locking, level
//! helpers, frame inspection, and Python interop utilities for native `logging`.

use std::cell::RefCell;
use std::rc::Rc;

use crate::ast::BinaryOp;
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, lookup_exc_class};
use crate::value::{PyClass, PyModule, Value, ValueKind};

pub(super) use crate::builtin_modules::bz2::support::{
    ClassRc, call, call_kw, getattr_opt, hasattr, is_exception as is_exception_match, method,
    repr_of, truthy, type_error, value_error,
};

// ---------------------------------------------------------------------------
// Constants matching CPython 3.12.3 Lib/logging/__init__.py
// ---------------------------------------------------------------------------

pub(super) const CRITICAL: i64 = 50;
pub(super) const FATAL: i64 = CRITICAL;
pub(super) const ERROR: i64 = 40;
pub(super) const WARNING: i64 = 30;
pub(super) const WARN: i64 = WARNING;
pub(super) const INFO: i64 = 20;
pub(super) const DEBUG: i64 = 10;
pub(super) const NOTSET: i64 = 0;

pub(super) const BASIC_FORMAT: &str = "%(levelname)s:%(name)s:%(message)s";
pub(super) const DEFAULT_SRCFILE: &str = "<frozen logging>";

pub(super) const AUTHOR: &str = "Vinay Sajip <vinay_sajip@red-dove.com>";
pub(super) const STATUS: &str = "production";
pub(super) const VERSION: &str = "0.5.1.2";
pub(super) const DATE: &str = "07 February 2010";

pub(super) const ALL: &[&str] = &[
    "BASIC_FORMAT",
    "BufferingFormatter",
    "CRITICAL",
    "DEBUG",
    "ERROR",
    "FATAL",
    "FileHandler",
    "Filter",
    "Formatter",
    "Handler",
    "INFO",
    "LogRecord",
    "Logger",
    "LoggerAdapter",
    "NOTSET",
    "NullHandler",
    "StreamHandler",
    "WARN",
    "WARNING",
    "addLevelName",
    "basicConfig",
    "captureWarnings",
    "critical",
    "debug",
    "disable",
    "error",
    "exception",
    "fatal",
    "getLevelName",
    "getLogger",
    "getLoggerClass",
    "info",
    "log",
    "makeLogRecord",
    "setLoggerClass",
    "shutdown",
    "warn",
    "warning",
    "getLogRecordFactory",
    "setLogRecordFactory",
    "lastResort",
    "raiseExceptions",
    "getLevelNamesMapping",
    "getHandlerByName",
    "getHandlerNames",
];

// ---------------------------------------------------------------------------
// Per-interpreter state (`gil_local!`)
// ---------------------------------------------------------------------------

pub(super) struct State {
    pub(super) module: Rc<RefCell<PyModule>>,
    pub(super) start_time: f64,
    pub(super) srcfile: String,
    pub(super) level_to_name: Value,
    pub(super) name_to_level: Value,
    pub(super) lock: Value,
    pub(super) handlers: Value,
    pub(super) handler_list: Value,
    pub(super) styles: Value,
    pub(super) default_formatter: Value,
    pub(super) default_last_resort: Value,
    pub(super) logger_class: Value,
    pub(super) log_record_factory: Value,
    pub(super) root: Value,
    pub(super) manager: Value,
    pub(super) warnings_showwarning: Option<Value>,
    pub(super) rlock_class: ClassRc,
    pub(super) handler_ref_class: ClassRc,
    pub(super) showwarning_fn: Value,
    pub(super) open_log_file_fn: Value,
}

pyrust_core::gil_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

pub(super) fn install_state(state: State) {
    STATE.with(|slot| *slot.borrow_mut() = Some(state));
}

pub(super) fn with_state<R>(f: impl FnOnce(&State) -> R) -> Result<R> {
    STATE.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(f)
            .ok_or_else(|| PyError::runtime("logging: module state is not initialised".into()))
    })
}

pub(super) fn with_state_mut<R>(f: impl FnOnce(&mut State) -> R) -> Result<R> {
    STATE.with(|slot| {
        slot.borrow_mut()
            .as_mut()
            .map(f)
            .ok_or_else(|| PyError::runtime("logging: module state is not initialised".into()))
    })
}

/// Read an attribute from the live `logging` module (honoring user rebindings
/// such as `logging.raiseExceptions = False` or `logging.lastResort = None`).
pub(super) fn mod_attr(name: &str) -> Result<Option<Value>> {
    with_state(|s| s.module.borrow().get_attr_value(name))
}

/// Read an attribute from the live `logging` module, raising `NameError` if missing.
pub(super) fn global(name: &str) -> Result<Value> {
    mod_attr(name)?
        .ok_or_else(|| PyError::named("NameError", format!("name '{name}' is not defined")))
}

/// Mirror a module-level update onto the live `logging` module.
pub(super) fn set_mod_attr(name: &str, value: Value) -> Result<()> {
    with_state(|s| {
        s.module.borrow_mut().attrs.insert(name.to_string(), value);
    })
}

pub(super) fn mod_bool(interp: &mut Interpreter, name: &str, default: bool) -> Result<bool> {
    match mod_attr(name)? {
        Some(v) => truthy(interp, &v),
        None => Ok(default),
    }
}

pub(super) fn class_of(val: Option<Value>, name: &str) -> Result<ClassRc> {
    match val.as_ref().map(Value::kind) {
        Some(ValueKind::PyClass(cls)) => Ok(Rc::clone(cls)),
        _ => Err(PyError::runtime(format!("logging: {name} is not a class"))),
    }
}

pub(super) fn make_generic_alias(cls: &Value, item: &Value) -> Value {
    let args = match item.kind() {
        ValueKind::Tuple(_) => item.clone(),
        _ => Value::tuple(vec![item.clone()]),
    };
    pyrust_builtins::generic_alias::generic_alias(cls.clone(), args)
}

// ---------------------------------------------------------------------------
// Python helper operations
// ---------------------------------------------------------------------------

pub(super) fn call_expanded(
    interp: &mut Interpreter,
    callee: Value,
    pos: &[Value],
    kw: &[(String, Value)],
) -> Result<Value> {
    let mut expanded: Vec<ExpandedCallArg> = pos
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    for (k, v) in kw {
        expanded.push(ExpandedCallArg {
            name: Some(k.clone()),
            value: v.clone(),
        });
    }
    interp.call_function_expanded(callee, &expanded)
}

pub(super) fn method_expanded(
    interp: &mut Interpreter,
    target: &Value,
    name: &str,
    pos: &[Value],
    kw: &[(String, Value)],
) -> Result<Value> {
    let callee = interp.get_attr(target, name)?;
    call_expanded(interp, callee, pos, kw)
}

pub(super) fn call_class_method(
    interp: &mut Interpreter,
    cls_name: &str,
    method_name: &str,
    pos: &[Value],
    kw: &[(&str, Value)],
) -> Result<Value> {
    let cls = global(cls_name)?;
    let func = interp.get_attr(&cls, method_name)?;
    call_kw(interp, func, pos, kw)
}

pub(super) fn isinstance(interp: &mut Interpreter, obj: &Value, cls: &Value) -> Result<bool> {
    let res = call(
        interp,
        Value::builtin_function("isinstance"),
        &[obj.clone(), cls.clone()],
    )?;
    truthy(interp, &res)
}

pub(super) fn issubclass(interp: &mut Interpreter, sub: &Value, base: &Value) -> Result<bool> {
    let res = call(
        interp,
        Value::builtin_function("issubclass"),
        &[sub.clone(), base.clone()],
    )?;
    truthy(interp, &res)
}

pub(super) fn is_int_value(interp: &mut Interpreter, v: &Value) -> Result<bool> {
    match v.kind() {
        ValueKind::Int(_) | ValueKind::BigInt(_) | ValueKind::Bool(_) => Ok(true),
        ValueKind::PyInstance(_) => {
            let int_cls = crate::interpreter::primitive_class_by_name("int")
                .map(Value::py_class)
                .ok_or_else(|| PyError::runtime("missing int class".into()))?;
            isinstance(interp, v, &int_cls)
        }
        _ => Ok(false),
    }
}

pub(super) fn is_str_value(interp: &mut Interpreter, v: &Value) -> Result<bool> {
    match v.kind() {
        ValueKind::Str(_) => Ok(true),
        ValueKind::PyInstance(_) => {
            let str_cls = crate::interpreter::primitive_class_by_name("str")
                .map(Value::py_class)
                .ok_or_else(|| PyError::runtime("missing str class".into()))?;
            isinstance(interp, v, &str_cls)
        }
        _ => Ok(false),
    }
}

pub(super) fn str_text(interp: &mut Interpreter, v: &Value) -> Result<String> {
    if let ValueKind::Str(s) = v.kind() {
        return Ok(s.to_string());
    }
    let s = call(
        interp,
        Value::builtin_function("str"),
        std::slice::from_ref(v),
    )?;
    match s.kind() {
        ValueKind::Str(t) => Ok(t.to_string()),
        _ => Ok(String::new()),
    }
}

pub(super) fn attr_str(interp: &mut Interpreter, obj: &Value, name: &str) -> Result<String> {
    let v = interp.get_attr(obj, name)?;
    str_text(interp, &v)
}

pub(super) fn attr_truthy(interp: &mut Interpreter, obj: &Value, name: &str) -> Result<bool> {
    let v = interp.get_attr(obj, name)?;
    truthy(interp, &v)
}

pub(super) fn is_recursion_or_fatal(interp: &mut Interpreter, err: &PyError) -> bool {
    is_exception_match(interp, err, "RecursionError")
        || !is_exception_match(interp, err, "Exception")
}

pub(super) fn class_name_of(interp: &mut Interpreter, obj: &Value) -> Result<String> {
    let cls = interp.get_attr(obj, "__class__")?;
    let name = interp.get_attr(&cls, "__name__")?;
    str_text(interp, &name)
}

pub(super) fn warn_deprecated(interp: &mut Interpreter, message: &str) -> Result<()> {
    let warnings = interp.load_module("warnings")?;
    let warn = interp.get_attr(&warnings, "warn")?;
    let category = lookup_exc_class("DeprecationWarning")
        .map(Value::py_class)
        .ok_or_else(|| PyError::runtime("DeprecationWarning is missing".into()))?;
    // Native functions push no Python frame, so stacklevel=1 targets the caller.
    call(
        interp,
        warn,
        &[Value::string(message), category, Value::int(1)],
    )?;
    Ok(())
}

pub(super) fn text_encoding(interp: &mut Interpreter, encoding: &Value) -> Result<Value> {
    if !encoding.is_none() {
        return Ok(encoding.clone());
    }
    let sys = interp.load_module("sys")?;
    if let Ok(flags) = interp.get_attr(&sys, "flags")
        && let Some(utf8_mode) = getattr_opt(interp, &flags, "utf8_mode")?
        && truthy(interp, &utf8_mode)?
    {
        return Ok(Value::string("utf-8"));
    }
    Ok(Value::string("locale"))
}

pub(super) fn get_sys_module(interp: &mut Interpreter, name: &str) -> Result<Option<Value>> {
    let sys = interp.load_module("sys")?;
    let modules = interp.get_attr(&sys, "modules")?;
    let val = method(interp, &modules, "get", &[Value::string(name)])?;
    if val.is_none() {
        Ok(None)
    } else {
        Ok(Some(val))
    }
}

pub(super) fn normcase_str(interp: &mut Interpreter, path: &str) -> Result<String> {
    let os = interp.load_module("os")?;
    let os_path = interp.get_attr(&os, "path")?;
    let res = method(interp, &os_path, "normcase", &[Value::string(path)])?;
    str_text(interp, &res)
}

// ---------------------------------------------------------------------------
// Locking (`_RLock`, `_acquireLock`, `_releaseLock`)
// ---------------------------------------------------------------------------

pub(super) fn rlock_init(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    interp.assign_attr(self_val.clone(), "_count", Value::int(0))?;
    Ok(Value::none())
}

pub(super) fn rlock_acquire(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let count = interp
        .get_attr(self_val, "_count")
        .ok()
        .and_then(|v| match v.kind() {
            ValueKind::Int(n) => Some(n),
            _ => None,
        })
        .unwrap_or(0);
    interp.assign_attr(self_val.clone(), "_count", Value::int(count + 1))?;
    Ok(Value::bool_(true))
}

pub(super) fn rlock_release(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let count = interp
        .get_attr(self_val, "_count")
        .ok()
        .and_then(|v| match v.kind() {
            ValueKind::Int(n) => Some(n),
            _ => None,
        })
        .unwrap_or(0);
    if count <= 0 {
        return Err(PyError::named(
            "RuntimeError",
            "cannot release un-acquired lock".to_string(),
        ));
    }
    interp.assign_attr(self_val.clone(), "_count", Value::int(count - 1))?;
    Ok(Value::none())
}

pub(super) fn rlock_enter(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    method(interp, self_val, "acquire", &[])?;
    Ok(self_val.clone())
}

pub(super) fn rlock_exit(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    method(interp, self_val, "release", &[])?;
    Ok(Value::bool_(false))
}

pub(super) fn rlock_at_fork_reinit(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    interp.assign_attr(self_val.clone(), "_count", Value::int(0))?;
    Ok(Value::none())
}

pub(super) fn new_rlock(interp: &mut Interpreter) -> Result<Value> {
    let cls = with_state(|s| Rc::clone(&s.rlock_class))?;
    call(interp, Value::py_class(cls), &[])
}

pub(super) fn acquire_lock(interp: &mut Interpreter) -> Result<()> {
    let lock = with_state(|s| s.lock.clone())?;
    if truthy(interp, &lock)? {
        method(interp, &lock, "acquire", &[])?;
    }
    Ok(())
}

pub(super) fn release_lock(interp: &mut Interpreter) -> Result<()> {
    let lock = with_state(|s| s.lock.clone())?;
    if truthy(interp, &lock)? {
        method(interp, &lock, "release", &[])?;
    }
    Ok(())
}

pub(super) fn with_lock<R>(
    interp: &mut Interpreter,
    f: impl FnOnce(&mut Interpreter) -> Result<R>,
) -> Result<R> {
    acquire_lock(interp)?;
    let res = f(interp);
    let rel = release_lock(interp);
    match res {
        Ok(val) => {
            rel?;
            Ok(val)
        }
        Err(err) => Err(err),
    }
}

// ---------------------------------------------------------------------------
// `_HandlerRef` (callable handler reference compatible with `shutdown()`)
// ---------------------------------------------------------------------------

pub(super) fn handler_ref_init(
    interp: &mut Interpreter,
    self_val: &Value,
    handler: Value,
) -> Result<Value> {
    interp.assign_attr(self_val.clone(), "_handler", handler)?;
    Ok(Value::none())
}

pub(super) fn handler_ref_call(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    interp.get_attr(self_val, "_handler")
}

pub(super) fn new_handler_ref(interp: &mut Interpreter, handler: Value) -> Result<Value> {
    let cls = with_state(|s| Rc::clone(&s.handler_ref_class))?;
    call(interp, Value::py_class(cls), &[handler])
}

// ---------------------------------------------------------------------------
// Level helpers (`getLevelNamesMapping`, `getLevelName`, `addLevelName`, `_checkLevel`)
// ---------------------------------------------------------------------------

pub(super) fn get_level_names_mapping(interp: &mut Interpreter) -> Result<Value> {
    let d = with_state(|s| s.name_to_level.clone())?;
    method(interp, &d, "copy", &[])
}

pub(super) fn get_level_name(interp: &mut Interpreter, level: &Value) -> Result<Value> {
    let (l2n, n2l) = with_state(|s| (s.level_to_name.clone(), s.name_to_level.clone()))?;
    let res = method(interp, &l2n, "get", std::slice::from_ref(level))?;
    if !res.is_none() {
        return Ok(res);
    }
    let res2 = method(interp, &n2l, "get", std::slice::from_ref(level))?;
    if !res2.is_none() {
        return Ok(res2);
    }
    let text = str_text(interp, level)?;
    Ok(Value::string(format!("Level {text}")))
}

pub(super) fn add_level_name(
    interp: &mut Interpreter,
    level: Value,
    level_name: Value,
) -> Result<Value> {
    with_lock(interp, |interp| {
        let (l2n, n2l) = with_state(|s| (s.level_to_name.clone(), s.name_to_level.clone()))?;
        method(
            interp,
            &l2n,
            "__setitem__",
            &[level.clone(), level_name.clone()],
        )?;
        method(interp, &n2l, "__setitem__", &[level_name, level])?;
        Ok(Value::none())
    })
}

pub(super) fn check_level(interp: &mut Interpreter, level: &Value) -> Result<Value> {
    if is_int_value(interp, level)? {
        return Ok(level.clone());
    }
    // CPython: `elif str(level) == level:`
    let s = call(
        interp,
        Value::builtin_function("str"),
        std::slice::from_ref(level),
    )?;
    let eq = interp.eval_binary(s, BinaryOp::Eq, level.clone())?;
    if truthy(interp, &eq)? {
        let n2l = with_state(|st| st.name_to_level.clone())?;
        let contains = interp.eval_binary(level.clone(), BinaryOp::In, n2l.clone())?;
        if !truthy(interp, &contains)? {
            let r = repr_of(interp, level)?;
            return Err(value_error(format!("Unknown level: {r}")));
        }
        return interp.eval_index(&n2l, level.clone());
    }
    let r = repr_of(interp, level)?;
    Err(type_error(format!(
        "Level not an integer or a valid string: {r}"
    )))
}

// ---------------------------------------------------------------------------
// Frame helpers (`currentframe`, `_is_internal_frame`)
// ---------------------------------------------------------------------------

pub(super) fn currentframe(interp: &mut Interpreter) -> Result<Value> {
    let sys = interp.load_module("sys")?;
    if let Some(getframe) = getattr_opt(interp, &sys, "_getframe")? {
        // Native functions push no Python frame, so depth 0 IS the caller's frame.
        match call(interp, getframe, &[Value::int(0)]) {
            Ok(frame) => Ok(frame),
            Err(err) if is_exception_match(interp, &err, "ValueError") => Ok(Value::none()),
            Err(err) => Err(err),
        }
    } else {
        Ok(Value::none())
    }
}

pub(super) fn is_internal_frame(interp: &mut Interpreter, frame: &Value) -> Result<bool> {
    let f_code = interp.get_attr(frame, "f_code")?;
    let co_filename = interp.get_attr(&f_code, "co_filename")?;
    let co_filename_str = str_text(interp, &co_filename)?;
    let filename = normcase_str(interp, &co_filename_str)?;

    let srcfile_opt = match mod_attr("_srcfile")? {
        Some(v) if v.is_none() => None,
        Some(v) => Some(str_text(interp, &v)?),
        None => Some(with_state(|s| s.srcfile.clone())?),
    };
    if let Some(srcfile) = srcfile_opt
        && filename == srcfile
    {
        return Ok(true);
    }
    Ok(filename.contains("importlib") && filename.contains("_bootstrap"))
}

/// Set `__doc__` on a class in `module` during `post_load_init`.
pub(super) fn set_class_doc(cls: &Rc<RefCell<PyClass>>, doc: &str) {
    cls.borrow_mut()
        .attrs
        .insert("__doc__".to_string(), Value::string(doc));
}
