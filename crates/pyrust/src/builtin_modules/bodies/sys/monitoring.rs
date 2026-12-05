// `sys.monitoring` namespace (PEP 669, Python 3.12, issue #3246).
//
// Backed by per-interpreter `SharedFeatureStates::monitoring` so zero
// hot-path cost is incurred unless monitoring tools/events are enabled.
//
// Reference: <https://docs.python.org/3.12/library/sys.monitoring.html>

use std::cell::RefCell;
use std::rc::Rc;

use indexmap::IndexMap;

use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{FromValue, PyIndex};
use crate::interpreter::{ExpandedCallArg, Interpreter, reject_keyword_args_expanded};
use crate::value::{InstanceAttrs, PyClass, PyDict, PyInstance, PyKey, PyModule, Value};

pub(super) const DEBUGGER_ID: i64 = 0;
pub(super) const COVERAGE_ID: i64 = 1;
pub(super) const PROFILER_ID: i64 = 2;
pub(super) const OPTIMIZER_ID: i64 = 5;

// Python 3.12 PEP 669 event bitmask constants (`Include/internal/pycore_instruments.h`).
pub(super) const NO_EVENTS: i64 = 0;
pub(super) const PY_START: i64 = 1 << 0;
pub(super) const PY_RESUME: i64 = 1 << 1;
pub(super) const PY_RETURN: i64 = 1 << 2;
pub(super) const PY_YIELD: i64 = 1 << 3;
pub(super) const CALL: i64 = 1 << 4;
pub(super) const LINE: i64 = 1 << 5;
pub(super) const INSTRUCTION: i64 = 1 << 6;
pub(super) const JUMP: i64 = 1 << 7;
pub(super) const BRANCH: i64 = 1 << 8;
pub(super) const STOP_ITERATION: i64 = 1 << 9;
pub(super) const RAISE: i64 = 1 << 10;
pub(super) const EXCEPTION_HANDLED: i64 = 1 << 11;
pub(super) const PY_UNWIND: i64 = 1 << 12;
pub(super) const PY_THROW: i64 = 1 << 13;
pub(super) const RERAISE: i64 = 1 << 14;
pub(super) const C_RETURN: i64 = 1 << 15;
pub(super) const C_RAISE: i64 = 1 << 16;

const LOCAL_EVENTS_MASK: i64 = (1 << 10) - 1;
const ALL_EVENTS_MASK: i64 = (1 << 17) - 1;

const EVENT_TABLE: &[(&str, i64)] = &[
    ("NO_EVENTS", NO_EVENTS),
    ("PY_START", PY_START),
    ("PY_RESUME", PY_RESUME),
    ("PY_RETURN", PY_RETURN),
    ("PY_YIELD", PY_YIELD),
    ("CALL", CALL),
    ("LINE", LINE),
    ("INSTRUCTION", INSTRUCTION),
    ("JUMP", JUMP),
    ("BRANCH", BRANCH),
    ("STOP_ITERATION", STOP_ITERATION),
    ("RAISE", RAISE),
    ("EXCEPTION_HANDLED", EXCEPTION_HANDLED),
    ("PY_UNWIND", PY_UNWIND),
    ("PY_THROW", PY_THROW),
    ("RERAISE", RERAISE),
    ("C_RETURN", C_RETURN),
    ("C_RAISE", C_RAISE),
];

fn make_events_namespace() -> Value {
    let mut attrs = InstanceAttrs::new();
    for &(name, val) in EVENT_TABLE {
        attrs.insert(name, Value::int(val));
    }
    let mut cls_attrs = IndexMap::new();
    cls_attrs.insert("__module__".to_string(), Value::string("sys.monitoring"));
    let class = Rc::new(RefCell::new(PyClass::new(
        "events", "events", None, cls_attrs,
    )));
    Value::py_instance(Rc::new(RefCell::new(PyInstance { class, attrs })))
}

/// Build the `sys.monitoring` namespace module.
pub(super) fn make_monitoring_module() -> Value {
    let mut attrs = crate::value::ModuleAttrs::default();
    attrs.insert("DEBUGGER_ID".to_string(), Value::int(DEBUGGER_ID));
    attrs.insert("COVERAGE_ID".to_string(), Value::int(COVERAGE_ID));
    attrs.insert("PROFILER_ID".to_string(), Value::int(PROFILER_ID));
    attrs.insert("OPTIMIZER_ID".to_string(), Value::int(OPTIMIZER_ID));
    attrs.insert(
        "MISSING".to_string(),
        crate::interpreter::monitoring_missing(),
    );
    attrs.insert(
        "DISABLE".to_string(),
        crate::interpreter::monitoring_disable(),
    );
    attrs.insert("events".to_string(), make_events_namespace());

    for (name, reg) in [
        ("use_tool_id", "sys.monitoring.use_tool_id"),
        ("free_tool_id", "sys.monitoring.free_tool_id"),
        ("get_tool", "sys.monitoring.get_tool"),
        ("get_events", "sys.monitoring.get_events"),
        ("set_events", "sys.monitoring.set_events"),
        ("get_local_events", "sys.monitoring.get_local_events"),
        ("set_local_events", "sys.monitoring.set_local_events"),
        ("register_callback", "sys.monitoring.register_callback"),
        ("restart_events", "sys.monitoring.restart_events"),
        ("_all_events", "sys.monitoring._all_events"),
    ] {
        attrs.insert(name.to_string(), Value::builtin_function(reg));
    }

    Value::py_module(Rc::new(RefCell::new(PyModule::new(
        "sys.monitoring".to_string(),
        attrs,
    ))))
}

/// `C_RETURN | C_RAISE`: set only together with `CALL`, and stored as it.
const C_RETURN_EVENTS: i64 = C_RETURN | C_RAISE;
const C_CALL_EVENTS: i64 = C_RETURN_EVENTS | CALL;
/// Events `_all_events()` reports (CPython's ungrouped events).
const UNGROUPED_EVENT_COUNT: u32 = 15;

/// `TypeError` / `ValueError` messages of CPython's argument parsing, which
/// names some functions bare and others with their module.
fn qualified(name: &str) -> String {
    format!("sys.monitoring.{name}")
}

/// Positional arguments of an Argument-Clinic function taking `n` of them.
fn clinic_args<'a>(
    args: &'a [ExpandedCallArg],
    name: &str,
    n: usize,
) -> Result<&'a [ExpandedCallArg]> {
    reject_keyword_args_expanded(&qualified(name), args)?;
    if args.len() != n {
        return Err(PyError::named(
            "TypeError",
            format!("{name} expected {n} arguments, got {}", args.len()),
        ));
    }
    Ok(args)
}

/// The argument of a `METH_O` function.
fn single_arg<'a>(args: &'a [ExpandedCallArg], name: &str) -> Result<&'a Value> {
    reject_keyword_args_expanded(&qualified(name), args)?;
    if args.len() != 1 {
        return Err(PyError::named(
            "TypeError",
            format!(
                "{}() takes exactly one argument ({} given)",
                qualified(name),
                args.len()
            ),
        ));
    }
    Ok(&args[0].value)
}

/// Reject arguments to a `METH_NOARGS` function.
fn no_args(args: &[ExpandedCallArg], name: &str) -> Result<()> {
    reject_keyword_args_expanded(&qualified(name), args)?;
    if !args.is_empty() {
        return Err(PyError::named(
            "TypeError",
            format!(
                "{}() takes no arguments ({} given)",
                qualified(name),
                args.len()
            ),
        ));
    }
    Ok(())
}

/// An argument converted like Argument Clinic's `int`.
fn c_int(interp: &mut Interpreter, val: &Value, name: &str, arg: &str) -> Result<i64> {
    let too_large = || PyError::named("OverflowError", "Python int too large to convert to C int");
    let index = PyIndex::try_from_value_with_interp(interp, val, name, arg)?;
    let value = index.as_i64().ok_or_else(too_large)?;
    if i32::try_from(value).is_err() {
        return Err(too_large());
    }
    Ok(value)
}

/// `check_valid_tool`.
fn valid_tool(id: i64) -> Result<usize> {
    if !(0..6).contains(&id) {
        return Err(PyError::named(
            "ValueError",
            format!("invalid tool {id} (must be between 0 and 5)"),
        ));
    }
    Ok(id as usize)
}

/// `check_tool`: the tool must have been claimed with `use_tool_id()`.
fn tool_in_use(interp: &Interpreter, tool: usize) -> Result<()> {
    if interp.features().monitoring().tools[tool].is_none() {
        return Err(PyError::named(
            "ValueError",
            format!("tool {tool} is not in use"),
        ));
    }
    Ok(())
}

/// An event set as a C `int` prints in `0x%x`.
fn hex_event_set(event_set: i64) -> String {
    format!("{:x}", event_set as i32 as u32)
}

/// Reject `C_RETURN` / `C_RAISE` without `CALL`, then fold them into it.
fn fold_c_events(event_set: i64) -> Result<i64> {
    if event_set & C_RETURN_EVENTS != 0 && event_set & C_CALL_EVENTS != C_CALL_EVENTS {
        return Err(PyError::named(
            "ValueError",
            "cannot set C_RETURN or C_RAISE events independently",
        ));
    }
    Ok(event_set & !C_RETURN_EVENTS)
}

fn code_id(val: &Value) -> Result<i64> {
    if !pyrust_builtins::code::is_code(val) {
        return Err(PyError::named("TypeError", "code must be a code object"));
    }
    // A function's `__code__` object is only cached weakly, so a code object
    // can be rebuilt (new `id()`) once the previous one died; key by the
    // compiled code it wraps, which is what CPython's single code object
    // stands for (#3739: promptly released temporaries exposed this). The
    // VM looks local events up by the same `FnCode` address (#3859).
    Ok(pyrust_builtins::code::with_raw_code(val, |raw| {
        Rc::as_ptr(raw).cast::<()>() as usize as i64
    })
    .unwrap_or_else(|| val.object_id().as_int().unwrap_or(0)))
}

/// Re-derive which events the VM dispatches after tool state changed.
fn rearm(interp: &mut Interpreter) {
    interp.features().monitoring_mut().refresh_armed();
    interp.sync_vm_hooks_flags();
}

pub(super) fn use_tool_id(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    _fn_name: &str,
) -> Result<Value> {
    let args = clinic_args(args, "use_tool_id", 2)?;
    let tool = c_int(interp, &args[0].value, "use_tool_id", "tool_id")?;
    let tool = valid_tool(tool)?;
    let Some(name) = args[1].value.as_str() else {
        return Err(PyError::named("ValueError", "tool name must be a str"));
    };
    let name = name.to_owned();
    let mut st = interp.features().monitoring_mut();
    if st.tools[tool].is_some() {
        return Err(PyError::named(
            "ValueError",
            format!("tool {tool} is already in use"),
        ));
    }
    st.tools[tool] = Some(name);
    Ok(Value::none())
}

/// CPython 3.12.3 only releases the name: the tool's events and callbacks
/// stay in force.
pub(super) fn free_tool_id(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    _fn_name: &str,
) -> Result<Value> {
    let arg = single_arg(args, "free_tool_id")?;
    let tool = valid_tool(c_int(interp, arg, "free_tool_id", "tool_id")?)?;
    interp.features().monitoring_mut().tools[tool] = None;
    Ok(Value::none())
}

pub(super) fn get_tool(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    _fn_name: &str,
) -> Result<Value> {
    let arg = single_arg(args, "get_tool")?;
    let tool = valid_tool(c_int(interp, arg, "get_tool", "tool_id")?)?;
    let st = interp.features().monitoring();
    Ok(st.tools[tool]
        .as_deref()
        .map_or_else(Value::none, Value::string))
}

pub(super) fn get_events(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    _fn_name: &str,
) -> Result<Value> {
    let arg = single_arg(args, "get_events")?;
    let tool = valid_tool(c_int(interp, arg, "get_events", "tool_id")?)?;
    Ok(Value::int(
        interp.features().monitoring().global_events[tool],
    ))
}

pub(super) fn set_events(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    _fn_name: &str,
) -> Result<Value> {
    let args = clinic_args(args, "set_events", 2)?;
    let tool = c_int(interp, &args[0].value, "set_events", "tool_id")?;
    let event_set = c_int(interp, &args[1].value, "set_events", "event_set")?;
    let tool = valid_tool(tool)?;
    if !(0..=ALL_EVENTS_MASK).contains(&event_set) {
        return Err(PyError::named(
            "ValueError",
            format!("invalid event set 0x{}", hex_event_set(event_set)),
        ));
    }
    let event_set = fold_c_events(event_set)?;
    tool_in_use(interp, tool)?;
    interp.features().monitoring_mut().global_events[tool] = event_set;
    rearm(interp);
    Ok(Value::none())
}

pub(super) fn get_local_events(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    _fn_name: &str,
) -> Result<Value> {
    let args = clinic_args(args, "get_local_events", 2)?;
    let tool = c_int(interp, &args[0].value, "get_local_events", "tool_id")?;
    let code = code_id(&args[1].value)?;
    let tool = valid_tool(tool)?;
    let mask = interp.features().monitoring().local_events[tool]
        .get(&code)
        .copied()
        .unwrap_or(0);
    Ok(Value::int(mask))
}

pub(super) fn set_local_events(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    _fn_name: &str,
) -> Result<Value> {
    let args = clinic_args(args, "set_local_events", 3)?;
    let tool = c_int(interp, &args[0].value, "set_local_events", "tool_id")?;
    let event_set = c_int(interp, &args[2].value, "set_local_events", "event_set")?;
    let code = code_id(&args[1].value)?;
    let tool = valid_tool(tool)?;
    let event_set = fold_c_events(event_set)?;
    if event_set & !LOCAL_EVENTS_MASK != 0 {
        return Err(PyError::named(
            "ValueError",
            format!("invalid local event set 0x{}", hex_event_set(event_set)),
        ));
    }
    tool_in_use(interp, tool)?;
    {
        let mut st = interp.features().monitoring_mut();
        if event_set == 0 {
            st.local_events[tool].remove(&code);
        } else {
            st.local_events[tool].insert(code, event_set);
        }
    }
    rearm(interp);
    Ok(Value::none())
}

/// Any object is accepted as the callback; calling a non-callable fails
/// only when its event fires, as in CPython.
pub(super) fn register_callback(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    _fn_name: &str,
) -> Result<Value> {
    let args = clinic_args(args, "register_callback", 3)?;
    let tool = c_int(interp, &args[0].value, "register_callback", "tool_id")?;
    let event = c_int(interp, &args[1].value, "register_callback", "event")?;
    let tool = valid_tool(tool)?;
    if (event as i32 as u32).count_ones() != 1 {
        return Err(PyError::named(
            "ValueError",
            "The callback can only be set for one event at a time",
        ));
    }
    if event & !ALL_EVENTS_MASK != 0 {
        return Err(PyError::named(
            "ValueError",
            format!("invalid event {event}"),
        ));
    }
    let func = args[2].value.clone();
    let previous = {
        let mut st = interp.features().monitoring_mut();
        if func.is_none() {
            st.callbacks[tool].remove(&event)
        } else {
            st.callbacks[tool].insert(event, func)
        }
    };
    rearm(interp);
    Ok(previous.unwrap_or_else(Value::none))
}

/// Re-enable every event a callback switched off by returning `DISABLE`.
pub(super) fn restart_events(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    _fn_name: &str,
) -> Result<Value> {
    no_args(args, "restart_events")?;
    interp.features().monitoring_mut().disabled.clear();
    rearm(interp);
    Ok(Value::none())
}

/// `{event name: mask of the tools with it enabled globally}`.
pub(super) fn all_events(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    _fn_name: &str,
) -> Result<Value> {
    no_args(args, "_all_events")?;
    let mut d = PyDict::default();
    let st = interp.features().monitoring();
    for event in 0..UNGROUPED_EVENT_COUNT {
        let bit = 1i64 << event;
        let tools = st
            .global_events
            .iter()
            .enumerate()
            .filter(|(_, events)| *events & bit != 0)
            .fold(0i64, |mask, (tool, _)| mask | (1 << tool));
        if tools != 0 {
            d.insert(
                PyKey::str_from(crate::interpreter::monitoring_event::NAMES[event as usize]),
                Value::int(tools),
            );
        }
    }
    Ok(Value::dict(d))
}
