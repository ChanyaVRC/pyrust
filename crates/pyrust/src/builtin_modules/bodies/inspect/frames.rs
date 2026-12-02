//! Frame, stack, generator and coroutine inspection: `Traceback` and
//! `FrameInfo` (named-tuple subclasses with a `positions` attribute),
//! `_get_code_position` / `_get_code_position_from_tb`, `getframeinfo`,
//! `getlineno`, `getouterframes`, `getinnerframes`, `currentframe`,
//! `stack`, `trace`, and the `get{generator,coroutine,asyncgen}{state,
//! locals}` functions.
//!
//! `currentframe()` and `stack()` are native, so they have no frame of
//! their own: the innermost Python frame (`sys._getframe()`) is already
//! their caller's, which is what the source's `sys._getframe(1)` returns.
//!
//! CPython's `f_lineno` / `f_lasti` are live; a PyRust frame object keeps
//! the values it was created with, so for a frame that is still executing
//! the running line and instruction come from the interpreter
//! (`Interpreter::live_frame_position`).  PyRust tracebacks report
//! `tb_lasti == -1`, and a frame instruction may lie past its code's
//! `co_positions()`: such positions are unknown (`(lineno, None, None,
//! None)`), as CPython reports for an instruction without position
//! information.

use crate::error::Result;
use crate::interpreter::Interpreter;
use crate::value::Value;

use super::predicates::{isasyncgen, isframe, isgenerator, istraceback};
use super::source::{findsource, getfile, getsourcefile};
use super::support::{
    call, call_kw, collect, getattr_or, global, global_attr, hasattr, repr_of, set_attr, slice,
    truthy, type_error,
};

// ---------------------------------------------------------------------------
// Traceback / FrameInfo
// ---------------------------------------------------------------------------

/// `Traceback.__new__(cls, filename, lineno, function, code_context, index,
/// *, positions=None)` and `FrameInfo.__new__` (one more leading field):
/// `super().__new__(cls, *fields)` then `instance.positions = positions`.
pub(super) fn named_tuple_new(
    interp: &mut Interpreter,
    base_name: &str,
    cls: Value,
    fields: Vec<Value>,
    positions: Value,
) -> Result<Value> {
    let base = global(base_name)?;
    let new = interp.get_attr(&base, "__new__")?;
    let mut args = Vec::with_capacity(fields.len() + 1);
    args.push(cls);
    args.extend(fields);
    let instance = call(interp, new, &args)?;
    set_attr(interp, &instance, "positions", positions)?;
    Ok(instance)
}

/// `Traceback.__repr__` / `FrameInfo.__repr__`.
pub(super) fn named_tuple_repr(
    interp: &mut Interpreter,
    this: &Value,
    class_name: &str,
    fields: &[&str],
) -> Result<Value> {
    let mut parts = Vec::with_capacity(fields.len());
    for field in fields {
        let value = interp.get_attr(this, field)?;
        parts.push(format!("{field}={}", repr_of(interp, &value)?));
    }
    Ok(Value::string(format!("{class_name}({})", parts.join(", "))))
}

pub(super) const TRACEBACK_FIELDS: [&str; 6] = [
    "filename",
    "lineno",
    "function",
    "code_context",
    "index",
    "positions",
];

pub(super) const FRAME_INFO_FIELDS: [&str; 7] = [
    "frame",
    "filename",
    "lineno",
    "function",
    "code_context",
    "index",
    "positions",
];

// ---------------------------------------------------------------------------
// Positions
// ---------------------------------------------------------------------------

/// `(None, None, None, None)`.
fn no_positions() -> Vec<Value> {
    vec![Value::none(), Value::none(), Value::none(), Value::none()]
}

/// `_get_code_position(code, instruction_index)`.
pub(super) fn get_code_position(
    interp: &mut Interpreter,
    code: &Value,
    instruction_index: &Value,
) -> Result<Value> {
    let index = super::support::int_of(interp, instruction_index)?;
    if index < 0 {
        return Ok(Value::tuple(no_positions()));
    }
    let co_positions = interp.get_attr(code, "co_positions")?;
    let positions_gen = call(interp, co_positions, &[])?;
    // The nth entry in code.co_positions() corresponds to instruction (2*n)th
    // since Python 3.10+
    let itertools = global("itertools")?;
    let islice = interp.get_attr(&itertools, "islice")?;
    let sliced = call(
        interp,
        islice,
        &[
            positions_gen,
            Value::int(index.div_euclid(2)),
            Value::none(),
        ],
    )?;
    let next = super::support::builtin(interp, "next")?;
    call(interp, next, &[sliced])
}

/// `_get_code_position_from_tb(tb)`.
pub(super) fn get_code_position_from_tb(interp: &mut Interpreter, tb: &Value) -> Result<Value> {
    let frame = interp.get_attr(tb, "tb_frame")?;
    let code = interp.get_attr(&frame, "f_code")?;
    let lasti = interp.get_attr(tb, "tb_lasti")?;
    get_code_position(interp, &code, &lasti)
}

/// The four items of a positions tuple.
fn position_items(interp: &mut Interpreter, positions: &Value) -> Result<Vec<Value>> {
    let mut items = collect(interp, positions)?;
    items.resize_with(4, Value::none);
    Ok(items)
}

// ---------------------------------------------------------------------------
// getframeinfo / getouterframes / getinnerframes
// ---------------------------------------------------------------------------

/// `getframeinfo(frame, context=1)`.
pub(super) fn getframeinfo(
    interp: &mut Interpreter,
    frame: &Value,
    context: &Value,
) -> Result<Value> {
    let (frame, lineno, mut positions) = if istraceback(interp, frame)? {
        let positions = get_code_position_from_tb(interp, frame)?;
        let positions = position_items(interp, &positions)?;
        let lineno = interp.get_attr(frame, "tb_lineno")?;
        let frame = interp.get_attr(frame, "tb_frame")?;
        (frame, lineno, positions)
    } else {
        let (lineno, lasti) = frame_line_and_lasti(interp, frame)?;
        let code = interp.get_attr(frame, "f_code")?;
        // A PyRust frame's `f_lasti` may not locate an instruction of its
        // `co_positions()` (past their end, or on another line): its
        // positions are then unknown.
        let positions = super::support::try_except(interp, "StopIteration", |interp| {
            get_code_position(interp, &code, &lasti)
        })?;
        let mut positions = match positions {
            Ok(positions) => position_items(interp, &positions)?,
            Err(_) => no_positions(),
        };
        if !positions[0].is_none() && !super::support::eq(interp, &positions[0], &lineno)? {
            positions = no_positions();
        }
        (frame.clone(), lineno, positions)
    };

    if positions[0].is_none() {
        positions[0] = lineno;
    }
    let lineno = positions[0].clone();

    if !isframe(interp, &frame)? {
        let shown = repr_of(interp, &frame)?;
        return Err(type_error(format!(
            "{shown} is not a frame or traceback object"
        )));
    }

    let mut filename = getsourcefile(interp, &frame)?;
    if !truthy(interp, &filename)? {
        filename = getfile(interp, &frame)?;
    }
    let context_n = super::support::int_of(interp, context)?;
    let (lines, index) = if context_n > 0 {
        let line_n = super::support::int_of(interp, &lineno)?;
        let start = line_n - 1 - context_n.div_euclid(2);
        match super::support::try_except(interp, "OSError", |interp| findsource(interp, &frame))? {
            Err(_) => (Value::none(), Value::none()),
            Ok(found) => {
                let pair = collect(interp, &found)?;
                let lines = pair[0].clone();
                let count = super::support::len(interp, &lines)?;
                let start = start.min(count - context_n).max(0);
                let lines = slice(
                    interp,
                    &lines,
                    Value::int(start),
                    Value::int(start + context_n),
                )?;
                (lines, Value::int(line_n - 1 - start))
            }
        }
    } else {
        (Value::none(), Value::none())
    };

    let code = interp.get_attr(&frame, "f_code")?;
    let function = interp.get_attr(&code, "co_name")?;
    let dis = global("dis")?;
    let positions_class = interp.get_attr(&dis, "Positions")?;
    let positions = call(interp, positions_class, &positions)?;
    let traceback = global("Traceback")?;
    call_kw(
        interp,
        traceback,
        &[filename, lineno, function, lines, index],
        &[("positions", positions)],
    )
}

/// `(frame.f_lineno, frame.f_lasti)`; for a frame that is still executing,
/// its running line and instruction (a PyRust frame object otherwise keeps
/// the values it was created with, CPython's are live).
fn frame_line_and_lasti(interp: &mut Interpreter, frame: &Value) -> Result<(Value, Value)> {
    if let Some((lineno, lasti)) = interp.live_frame_position(frame) {
        return Ok((Value::int(lineno), Value::int(lasti)));
    }
    let lineno = interp.get_attr(frame, "f_lineno")?;
    let lasti = interp.get_attr(frame, "f_lasti")?;
    Ok((lineno, lasti))
}

/// `getlineno(frame)`.
pub(super) fn getlineno(interp: &mut Interpreter, frame: &Value) -> Result<Value> {
    // FrameType.f_lineno is now a descriptor that grovels co_lnotab
    if let Some((lineno, _)) = interp.live_frame_position(frame) {
        return Ok(Value::int(lineno));
    }
    interp.get_attr(frame, "f_lineno")
}

/// `FrameInfo(frame, *traceback_info, positions=traceback_info.positions)`.
fn frame_info(interp: &mut Interpreter, frame: Value, traceback_info: &Value) -> Result<Value> {
    let mut fields = vec![frame];
    fields.extend(collect(interp, traceback_info)?);
    let positions = interp.get_attr(traceback_info, "positions")?;
    let frame_info = global("FrameInfo")?;
    call_kw(interp, frame_info, &fields, &[("positions", positions)])
}

/// `getouterframes(frame, context=1)`.
pub(super) fn getouterframes(
    interp: &mut Interpreter,
    frame: &Value,
    context: &Value,
) -> Result<Value> {
    let mut framelist = Vec::new();
    let mut frame = frame.clone();
    while truthy(interp, &frame)? {
        let traceback_info = getframeinfo(interp, &frame, context)?;
        framelist.push(frame_info(interp, frame.clone(), &traceback_info)?);
        frame = interp.get_attr(&frame, "f_back")?;
    }
    Ok(Value::list(framelist))
}

/// `getinnerframes(tb, context=1)`.
pub(super) fn getinnerframes(
    interp: &mut Interpreter,
    tb: &Value,
    context: &Value,
) -> Result<Value> {
    let mut framelist = Vec::new();
    let mut tb = tb.clone();
    while truthy(interp, &tb)? {
        let traceback_info = getframeinfo(interp, &tb, context)?;
        let frame = interp.get_attr(&tb, "tb_frame")?;
        framelist.push(frame_info(interp, frame, &traceback_info)?);
        tb = interp.get_attr(&tb, "tb_next")?;
    }
    Ok(Value::list(framelist))
}

/// `sys._getframe()` from native code: the innermost Python frame, which is
/// the frame of the caller of the native `def`.
fn caller_frame(interp: &mut Interpreter) -> Result<Option<Value>> {
    let sys = global("sys")?;
    if !hasattr(interp, &sys, "_getframe")? {
        return Ok(None);
    }
    let getframe = interp.get_attr(&sys, "_getframe")?;
    Ok(Some(call(interp, getframe, &[])?))
}

/// `currentframe()`.
pub(super) fn currentframe(interp: &mut Interpreter) -> Result<Value> {
    Ok(caller_frame(interp)?.unwrap_or_else(Value::none))
}

/// `stack(context=1)`.
pub(super) fn stack(interp: &mut Interpreter, context: &Value) -> Result<Value> {
    let getframe = global_attr(interp, "sys", "_getframe")?;
    let frame = call(interp, getframe, &[])?;
    getouterframes(interp, &frame, context)
}

/// `trace(context=1)`.
pub(super) fn trace(interp: &mut Interpreter, context: &Value) -> Result<Value> {
    let exception = global_attr(interp, "sys", "exception")?;
    let exc = call(interp, exception, &[])?;
    let tb = if exc.is_none() {
        Value::none()
    } else {
        interp.get_attr(&exc, "__traceback__")?
    };
    getinnerframes(interp, &tb, context)
}

// ---------------------------------------------------------------------------
// Generators, coroutines and asynchronous generators
// ---------------------------------------------------------------------------

/// The state constant names of one kind of generator-like object.
pub(super) struct StateNames {
    running: &'static str,
    suspended: &'static str,
    frame: &'static str,
    states: [&'static str; 4],
}

pub(super) const GENERATOR: StateNames = StateNames {
    running: "gi_running",
    suspended: "gi_suspended",
    frame: "gi_frame",
    states: ["GEN_CREATED", "GEN_RUNNING", "GEN_SUSPENDED", "GEN_CLOSED"],
};

pub(super) const COROUTINE: StateNames = StateNames {
    running: "cr_running",
    suspended: "cr_suspended",
    frame: "cr_frame",
    states: [
        "CORO_CREATED",
        "CORO_RUNNING",
        "CORO_SUSPENDED",
        "CORO_CLOSED",
    ],
};

pub(super) const ASYNC_GENERATOR: StateNames = StateNames {
    running: "ag_running",
    suspended: "ag_suspended",
    frame: "ag_frame",
    states: [
        "AGEN_CREATED",
        "AGEN_RUNNING",
        "AGEN_SUSPENDED",
        "AGEN_CLOSED",
    ],
};

/// `get{generator,coroutine,asyncgen}state(obj)`.
pub(super) fn getstate(interp: &mut Interpreter, obj: &Value, names: &StateNames) -> Result<Value> {
    let running = interp.get_attr(obj, names.running)?;
    if truthy(interp, &running)? {
        return global(names.states[1]);
    }
    let suspended = interp.get_attr(obj, names.suspended)?;
    if truthy(interp, &suspended)? {
        return global(names.states[2]);
    }
    let frame = interp.get_attr(obj, names.frame)?;
    if frame.is_none() {
        return global(names.states[3]);
    }
    global(names.states[0])
}

/// `getgeneratorlocals(generator)`.
pub(super) fn getgeneratorlocals(interp: &mut Interpreter, generator: &Value) -> Result<Value> {
    if !isgenerator(interp, generator)? {
        let shown = repr_of(interp, generator)?;
        return Err(type_error(format!("{shown} is not a Python generator")));
    }
    frame_locals(interp, generator, "gi_frame")
}

/// `getcoroutinelocals(coroutine)`.
pub(super) fn getcoroutinelocals(interp: &mut Interpreter, coroutine: &Value) -> Result<Value> {
    frame_locals(interp, coroutine, "cr_frame")
}

/// `getasyncgenlocals(agen)`.
pub(super) fn getasyncgenlocals(interp: &mut Interpreter, agen: &Value) -> Result<Value> {
    if !isasyncgen(interp, agen)? {
        let shown = repr_of(interp, agen)?;
        return Err(type_error(format!(
            "{shown} is not a Python async generator"
        )));
    }
    frame_locals(interp, agen, "ag_frame")
}

/// `frame = getattr(obj, attr, None)`; its `f_locals`, or `{}`.
fn frame_locals(interp: &mut Interpreter, obj: &Value, attr: &str) -> Result<Value> {
    let frame = getattr_or(interp, obj, attr, Value::none())?;
    if frame.is_none() {
        return Ok(super::support::new_dict());
    }
    let frame = interp.get_attr(obj, attr)?;
    interp.get_attr(&frame, "f_locals")
}
