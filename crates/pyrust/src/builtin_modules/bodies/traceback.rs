// `traceback` module — 100% native Rust port of CPython 3.12.3's
// `Lib/traceback.py` (issues #3152, #3547); no Python source is injected.
//
// The public surface is the source's: `FrameSummary` (a `__slots__` class
// with the lazily looked up `line` and tuple compatibility), `StackSummary`
// (a `list` subclass with `extract` / `_extract_from_extended_frame_gen` /
// `from_list` / `format_frame_summary` / `format`, including the PEP 657
// caret and `~` anchor rendering and the `[Previous line repeated N more
// times]` folding), `TracebackException` (chained `__cause__` /
// `__context__` with cycle detection, `__notes__`, `SyntaxError` carets,
// exception groups with `max_group_width` / `max_group_depth`, the "Did you
// mean" suggestions, and its lazy `format` / `format_exception_only`
// generators), `_ExceptionPrintContext`, and every module function
// (`print_list`, `format_list`, `print_tb`, `format_tb`, `extract_tb`,
// `print_exception`, `format_exception`, `format_exception_only`,
// `print_exc`, `format_exc`, `print_last`, `print_stack`, `format_stack`,
// `extract_stack`, `clear_frames`, `walk_stack`, `walk_tb` and the private
// helpers), in the source's namespace and class-dictionary order with its
// docstrings and `def` argument errors.
//
// As in the source, the module globals (`StackSummary`, `FrameSummary`,
// `TracebackException`, `linecache`, `sys`, `_sentinel`, ...) are read at
// call time, and methods are called through the instance, so subclasses,
// patched globals and custom `_ctx` objects behave as in CPython.  The
// generators are lazy: each `next()` runs the body to its next `yield`.
//
// Deliberate differences: `walk_stack(None)` resolves its starting frame
// from the innermost Python frame (the source skips its own generator frame
// and the `StackSummary.extract` frames, which do not exist natively: the
// caller of `extract` when native `extract` drives it, three frames further
// out when Python code advances it, as in CPython).  PyRust tracebacks
// report `tb_lasti == -1`, so `co_positions` cannot locate the raising
// instruction; `_walk_tb_with_full_positions` instead takes the PEP 657 span
// the runtime recorded on each traceback node (the one the uncaught-exception
// printer renders), so extracted frames carry `colno` / `end_colno` and
// render the source's carets and `~^~` anchors.  A node without a recorded
// span (and every live-stack frame) has no column positions, as for any
// CPython frame without one.
//
// Layout of `bodies/traceback/`: `args` (CPython `def` argument binding),
// `support` (interpreter plumbing, text primitives, lazy generators),
// `frame_summary`, `stack_summary` (with the frame walkers and caret
// helpers), `exception` (`TracebackException` construction and the
// suggestions), `format` (`_ExceptionPrintContext` and the rendering
// generators), `docs` (CPython's docstrings), `tests` (Rust unit tests).
//
// Reference: <https://docs.python.org/3.12/library/traceback.html>

#[path = "traceback/args.rs"]
mod args;
#[path = "traceback/docs.rs"]
mod docs;
#[path = "traceback/exception.rs"]
mod exception;
#[path = "traceback/format.rs"]
mod format;
#[path = "traceback/frame_summary.rs"]
mod frame_summary;
#[path = "traceback/stack_summary.rs"]
mod stack_summary;
#[path = "traceback/support.rs"]
pub(crate) mod support;
#[cfg(test)]
#[path = "traceback/tests.rs"]
mod tests;

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::PyValueRef;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, Value, ValueKind};

use args::{
    CLEAR_FRAMES, EXTRACT_STACK, EXTRACT_TB, FORMAT_EXC, FORMAT_EXCEPTION, FORMAT_EXCEPTION_ONLY,
    FORMAT_LIST, FORMAT_STACK, FORMAT_TB, PARSE_VALUE_TB, PRINT_EXC, PRINT_EXCEPTION, PRINT_LAST,
    PRINT_LIST, PRINT_STACK, PRINT_TB, SAFE_STRING, SENTINEL_REPR, bind,
};
use support::{
    ClassRc, PyIter, SafeFunc, call, call_kw, call_method, call_method_kw, caller_frame,
    file_or_stderr, global, global_attr, hasattr, isinstance_builtin, join, print_item,
    safe_string, try_except, type_name, type_of,
};

/// `__all__`.
const ALL: [&str; 19] = [
    "extract_stack",
    "extract_tb",
    "format_exception",
    "format_exception_only",
    "format_list",
    "format_stack",
    "format_tb",
    "print_exc",
    "format_exc",
    "print_exception",
    "print_last",
    "print_stack",
    "print_tb",
    "clear_frames",
    "FrameSummary",
    "StackSummary",
    "TracebackException",
    "walk_stack",
    "walk_tb",
];

const CAUSE_MESSAGE: &str =
    "\nThe above exception was the direct cause of the following exception:\n\n";
const CONTEXT_MESSAGE: &str =
    "\nDuring handling of the above exception, another exception occurred:\n\n";

/// The module namespace after the import-system dunders, in CPython's order.
const NAMESPACE_ORDER: &[&str] = &[
    "collections",
    "itertools",
    "linecache",
    "sys",
    "textwrap",
    "suppress",
    "__all__",
    "print_list",
    "format_list",
    "print_tb",
    "format_tb",
    "extract_tb",
    "_cause_message",
    "_context_message",
    "_Sentinel",
    "_sentinel",
    "_parse_value_tb",
    "print_exception",
    "format_exception",
    "format_exception_only",
    "_format_final_exc_line",
    "_safe_string",
    "print_exc",
    "format_exc",
    "print_last",
    "print_stack",
    "format_stack",
    "extract_stack",
    "clear_frames",
    "FrameSummary",
    "walk_stack",
    "walk_tb",
    "_walk_tb_with_full_positions",
    "_get_code_position",
    "_RECURSIVE_CUTOFF",
    "StackSummary",
    "_byte_offset_to_character_offset",
    "_Anchors",
    "_extract_caret_anchors_from_line_segment",
    "_WIDE_CHAR_SPECIFIERS",
    "_display_width",
    "_ExceptionPrintContext",
    "TracebackException",
    "_MAX_CANDIDATE_ITEMS",
    "_MAX_STRING_SIZE",
    "_MOVE_COST",
    "_CASE_COST",
    "_substitution_cost",
    "_compute_suggestion_error",
    "_levenshtein_distance",
];

/// `FrameSummary.__slots__`.
const FRAME_SUMMARY_SLOTS: [&str; 8] = [
    "filename",
    "lineno",
    "end_lineno",
    "colno",
    "end_colno",
    "name",
    "_line",
    "locals",
];

/// The class-dictionary order of each class (`FrameSummary`'s member
/// descriptors are added in sorted order after its body, as `type()` does).
const CLASS_ORDERS: &[(&str, &[&str])] = &[
    ("_Sentinel", &["__module__", "__repr__", "__doc__"]),
    (
        "FrameSummary",
        &[
            "__module__",
            "__doc__",
            "__slots__",
            "__init__",
            "__eq__",
            "__getitem__",
            "__iter__",
            "__repr__",
            "__len__",
            "_original_line",
            "line",
        ],
    ),
    (
        "StackSummary",
        &[
            "__module__",
            "__doc__",
            "extract",
            "_extract_from_extended_frame_gen",
            "from_list",
            "format_frame_summary",
            "format",
        ],
    ),
    (
        "_ExceptionPrintContext",
        &["__module__", "__init__", "indent", "emit", "__doc__"],
    ),
    (
        "TracebackException",
        &[
            "__module__",
            "__doc__",
            "__init__",
            "from_exception",
            "_load_lines",
            "__eq__",
            "__str__",
            "format_exception_only",
            "_format_syntax_error",
            "format",
            "print",
            "__hash__",
        ],
    ),
];

/// The docstring of a native `traceback` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

fn str_list(items: &[&str]) -> Value {
    Value::list(items.iter().map(Value::string).collect())
}

// ---------------------------------------------------------------------------
// Module functions
// ---------------------------------------------------------------------------

/// `StackSummary.from_list(extracted_list).format()`.
fn formatted_list(interp: &mut Interpreter, extracted_list: Value) -> Result<Value> {
    let stack_summary = global("StackSummary")?;
    let stack = call_method(interp, &stack_summary, "from_list", &[extracted_list])?;
    call_method(interp, &stack, "format", &[])
}

fn print_list_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&PRINT_LIST, args)?;
    let extracted_list = bound.or_none(0);
    let file = file_or_stderr(interp, bound.or_none(1))?;
    let lines = formatted_list(interp, extracted_list)?;
    let iter = PyIter::new(interp, &lines)?;
    while let Some(item) = iter.next(interp)? {
        print_item(interp, item, &file)?;
    }
    Ok(Value::none())
}

fn format_list_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&FORMAT_LIST, args)?;
    formatted_list(interp, bound.or_none(0))
}

/// `extract_tb(tb, limit=limit)` through the module global.
fn call_extract_tb(interp: &mut Interpreter, tb: Value, limit: Value) -> Result<Value> {
    let extract_tb = global("extract_tb")?;
    call_kw(interp, extract_tb, &[tb], &[("limit", limit)])
}

fn print_tb_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&PRINT_TB, args)?;
    let tb = bound.or_none(0);
    let limit = bound.or_none(1);
    let file = bound.or_none(2);
    let print_list = global("print_list")?;
    let extracted = call_extract_tb(interp, tb, limit)?;
    call_kw(interp, print_list, &[extracted], &[("file", file)])
}

fn format_tb_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&FORMAT_TB, args)?;
    let tb = bound.or_none(0);
    let limit = bound.or_none(1);
    let extracted = call_extract_tb(interp, tb, limit)?;
    call_method(interp, &extracted, "format", &[])
}

fn extract_tb_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&EXTRACT_TB, args)?;
    let tb = bound.or_none(0);
    let limit = bound.or_none(1);
    let stack_summary = global("StackSummary")?;
    let frames = stack_summary::walk_tb_full(tb);
    call_method_kw(
        interp,
        &stack_summary,
        "_extract_from_extended_frame_gen",
        &[frames],
        &[("limit", limit)],
    )
}

/// `_parse_value_tb(exc, value, tb)`.
fn parse_value_tb_values(
    interp: &mut Interpreter,
    exc: Value,
    value: Value,
    tb: Value,
) -> Result<(Value, Value)> {
    let sentinel = global("_sentinel")?;
    let value_implicit = value.is_identical_to(&sentinel);
    let tb_implicit = tb.is_identical_to(&sentinel);
    if value_implicit != tb_implicit {
        return Err(support::value_error(
            "Both or neither of value and tb must be given",
        ));
    }
    if value_implicit && tb_implicit {
        if exc.is_none() {
            return Ok((Value::none(), Value::none()));
        }
        if isinstance_builtin(interp, &exc, "BaseException")? {
            let tb = interp.get_attr(&exc, "__traceback__")?;
            return Ok((exc, tb));
        }
        return Err(support::type_error(format!(
            "Exception expected for value, {} found",
            type_name(&exc)
        )));
    }
    Ok((value, tb))
}

fn parse_value_tb_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&PARSE_VALUE_TB, args)?;
    let exc = bound.or_none(0);
    let value = bound.or_none(1);
    let tb = bound.or_none(2);
    let (value, tb) = parse_value_tb_values(interp, exc, value, tb)?;
    Ok(Value::tuple(vec![value, tb]))
}

/// `TracebackException(type(value), value, tb, limit=limit, compact=True)`.
fn compact_exception(
    interp: &mut Interpreter,
    value: Value,
    tb: Value,
    limit: Value,
) -> Result<Value> {
    let class = global("TracebackException")?;
    call_kw(
        interp,
        class,
        &[type_of(&value), value, tb],
        &[("limit", limit), ("compact", Value::bool_(true))],
    )
}

fn print_exception_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&PRINT_EXCEPTION, args)?;
    let sentinel = support::default_sentinel()?;
    let exc = bound.or_none(0);
    let value = bound.or(1, || sentinel.clone());
    let tb = bound.or(2, || sentinel.clone());
    let limit = bound.or_none(3);
    let file = bound.or_none(4);
    let chain = bound.or_true(5);
    let (value, tb) = parse_value_tb_values(interp, exc, value, tb)?;
    let te = compact_exception(interp, value, tb, limit)?;
    call_method_kw(
        interp,
        &te,
        "print",
        &[],
        &[("file", file), ("chain", chain)],
    )?;
    Ok(Value::none())
}

fn format_exception_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&FORMAT_EXCEPTION, args)?;
    let sentinel = support::default_sentinel()?;
    let exc = bound.or_none(0);
    let value = bound.or(1, || sentinel.clone());
    let tb = bound.or(2, || sentinel.clone());
    let limit = bound.or_none(3);
    let chain = bound.or_true(4);
    let (value, tb) = parse_value_tb_values(interp, exc, value, tb)?;
    let te = compact_exception(interp, value, tb, limit)?;
    let lines = call_method_kw(interp, &te, "format", &[], &[("chain", chain)])?;
    collect_list(interp, &lines)
}

/// `list(iterable)`.
fn collect_list(interp: &mut Interpreter, iterable: &Value) -> Result<Value> {
    let iter = PyIter::new(interp, iterable)?;
    let mut items = Vec::new();
    while let Some(item) = iter.next(interp)? {
        items.push(item);
    }
    Ok(Value::list(items))
}

fn format_exception_only_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind(&FORMAT_EXCEPTION_ONLY, args)?;
    let sentinel = support::default_sentinel()?;
    let exc = bound.or_none(0);
    let mut value = bound.or(1, || sentinel.clone());
    if value.is_identical_to(&global("_sentinel")?) {
        value = exc;
    }
    let class = global("TracebackException")?;
    let te = call_kw(
        interp,
        class,
        &[type_of(&value), value, Value::none()],
        &[("compact", Value::bool_(true))],
    )?;
    let lines = call_method(interp, &te, "format_exception_only", &[])?;
    collect_list(interp, &lines)
}

fn safe_string_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&SAFE_STRING, args)?;
    let value = bound.or_none(0);
    let what = bound.or_none(1);
    let func = match bound.take(2) {
        Some(func) => SafeFunc::Other(func),
        None => SafeFunc::Str,
    };
    safe_string(interp, &value, &what, &func)
}

/// `sys.exception()`.
fn current_exception(interp: &mut Interpreter) -> Result<Value> {
    let exception = global_attr(interp, "sys", "exception")?;
    call(interp, exception, &[])
}

fn print_exc_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&PRINT_EXC, args)?;
    let limit = bound.or_none(0);
    let file = bound.or_none(1);
    let chain = bound.or_true(2);
    let print_exception = global("print_exception")?;
    let exc = current_exception(interp)?;
    call_kw(
        interp,
        print_exception,
        &[exc],
        &[("limit", limit), ("file", file), ("chain", chain)],
    )?;
    Ok(Value::none())
}

fn format_exc_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&FORMAT_EXC, args)?;
    let limit = bound.or_none(0);
    let chain = bound.or_true(1);
    let format_exception = global("format_exception")?;
    let exc = current_exception(interp)?;
    let lines = call_kw(
        interp,
        format_exception,
        &[exc],
        &[("limit", limit), ("chain", chain)],
    )?;
    let iter = PyIter::new(interp, &lines)?;
    let mut items = Vec::new();
    while let Some(item) = iter.next(interp)? {
        items.push(item);
    }
    join(interp, "", items)
}

fn print_last_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&PRINT_LAST, args)?;
    let limit = bound.or_none(0);
    let file = bound.or_none(1);
    let chain = bound.or_true(2);
    let sys = global("sys")?;
    if !hasattr(interp, &sys, "last_exc")? && !hasattr(interp, &sys, "last_type")? {
        return Err(support::value_error("no last exception"));
    }
    let print_exception = global("print_exception")?;
    // As in 3.12.3, the remaining arguments are passed by position.
    if hasattr(interp, &sys, "last_exc")? {
        let last_exc = interp.get_attr(&sys, "last_exc")?;
        call(interp, print_exception, &[last_exc, limit, file, chain])?;
    } else {
        let last_type = interp.get_attr(&sys, "last_type")?;
        let last_value = interp.get_attr(&sys, "last_value")?;
        let last_traceback = interp.get_attr(&sys, "last_traceback")?;
        call(
            interp,
            print_exception,
            &[last_type, last_value, last_traceback, limit, file, chain],
        )?;
    }
    Ok(Value::none())
}

/// `extract_stack(f, limit=limit)` through the module global.
fn call_extract_stack(interp: &mut Interpreter, f: Value, limit: Value) -> Result<Value> {
    let extract_stack = global("extract_stack")?;
    call_kw(interp, extract_stack, &[f], &[("limit", limit)])
}

/// `f`, or the caller's frame when `f is None` (the source's
/// `sys._getframe().f_back`).
fn frame_or_caller(interp: &mut Interpreter, f: Value) -> Result<Value> {
    if f.is_none() {
        caller_frame(interp)
    } else {
        Ok(f)
    }
}

fn print_stack_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&PRINT_STACK, args)?;
    let f = frame_or_caller(interp, bound.or_none(0))?;
    let limit = bound.or_none(1);
    let file = bound.or_none(2);
    let print_list = global("print_list")?;
    let extracted = call_extract_stack(interp, f, limit)?;
    call_kw(interp, print_list, &[extracted], &[("file", file)])?;
    Ok(Value::none())
}

fn format_stack_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&FORMAT_STACK, args)?;
    let f = frame_or_caller(interp, bound.or_none(0))?;
    let limit = bound.or_none(1);
    let format_list = global("format_list")?;
    let extracted = call_extract_stack(interp, f, limit)?;
    call(interp, format_list, &[extracted])
}

fn extract_stack_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&EXTRACT_STACK, args)?;
    let f = frame_or_caller(interp, bound.or_none(0))?;
    let limit = bound.or_none(1);
    let stack_summary = global("StackSummary")?;
    let walk_stack = global("walk_stack")?;
    let frames = call(interp, walk_stack, &[f])?;
    let stack = call_method_kw(
        interp,
        &stack_summary,
        "extract",
        &[frames],
        &[("limit", limit)],
    )?;
    call_method(interp, &stack, "reverse", &[])?;
    Ok(stack)
}

fn clear_frames_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&CLEAR_FRAMES, args)?;
    let mut tb = bound.or_none(0);
    while !tb.is_none() {
        try_except(interp, "RuntimeError", |interp| {
            let frame = interp.get_attr(&tb, "tb_frame")?;
            call_method(interp, &frame, "clear", &[])
        })?
        // Ignore the exception raised if the frame is still executing.
        .ok();
        tb = interp.get_attr(&tb, "tb_next")?;
    }
    Ok(Value::none())
}

fn sentinel_repr(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    bind(&SENTINEL_REPR, args)?;
    Ok(Value::string("<implicit>"))
}

// ---------------------------------------------------------------------------
// Post-import wiring
// ---------------------------------------------------------------------------

fn module_value(module: &Rc<RefCell<PyModule>>, name: &str) -> Result<Value> {
    module
        .borrow()
        .get_attr_value(name)
        .ok_or_else(|| PyError::runtime(format!("traceback: {name} is missing")))
}

fn class_of(module: &Rc<RefCell<PyModule>>, name: &str) -> Result<ClassRc> {
    match module_value(module, name)?.kind() {
        ValueKind::PyClass(class) => Ok(Rc::clone(class)),
        _ => Err(PyError::runtime(format!(
            "traceback: {name} is not a class"
        ))),
    }
}

/// Move `order`'s names, in that order, ahead of every other entry.
fn reorder<S: std::hash::BuildHasher>(
    attrs: &mut indexmap::IndexMap<String, Value, S>,
    order: &[&str],
) {
    for name in order.iter().rev() {
        if let Some(value) = attrs.shift_remove(*name) {
            attrs.shift_insert(0, (*name).to_string(), value);
        }
    }
}

/// Bind what `Lib/traceback.py` gets from its imports and module-level
/// statements: `collections` / `itertools` / `linecache` / `sys` /
/// `textwrap` / `suppress`, `_sentinel`, the `_Anchors` named tuple,
/// `FrameSummary`'s slots, and CPython's namespace and class-dictionary
/// order.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    // import collections.abc, itertools, linecache, sys, textwrap
    interp.load_module("collections.abc")?;
    let collections = interp.load_module("collections")?;
    let itertools = interp.load_module("itertools")?;
    let linecache = interp.load_module("linecache")?;
    let sys = interp.load_module("sys")?;
    let textwrap = interp.load_module("textwrap")?;
    // from contextlib import suppress
    let contextlib = interp.load_module("contextlib")?;
    let suppress = interp.get_attr(&contextlib, "suppress")?;

    // _sentinel = _Sentinel()
    let sentinel_class = module_value(module, "_Sentinel")?;
    let sentinel = call(interp, sentinel_class, &[])?;

    // _Anchors = collections.namedtuple("_Anchors", [...], defaults=["~", "^"])
    let namedtuple = interp.get_attr(&collections, "namedtuple")?;
    let anchors = call_kw(
        interp,
        namedtuple,
        &[
            Value::string("_Anchors"),
            str_list(&[
                "left_end_offset",
                "right_start_offset",
                "primary_char",
                "secondary_char",
            ]),
        ],
        &[
            ("defaults", str_list(&["~", "^"])),
            ("module", Value::string("traceback")),
        ],
    )?;

    let frame_summary = class_of(module, "FrameSummary")?;
    let mut slots: Vec<&str> = FRAME_SUMMARY_SLOTS.to_vec();
    slots.sort_unstable();
    let descriptors: Vec<(&str, Value)> = slots
        .iter()
        .map(|slot| {
            (
                *slot,
                pyrust_builtins::member_descriptor::member_descriptor(slot, &frame_summary),
            )
        })
        .collect();
    {
        let mut class = frame_summary.borrow_mut();
        class.slots = Some(FRAME_SUMMARY_SLOTS.iter().map(|s| s.to_string()).collect());
        for (slot, descriptor) in descriptors {
            class.attrs.insert(slot.to_string(), descriptor);
        }
        // `__eq__` without `__hash__` makes the class unhashable.
        class.attrs.insert("__hash__".to_string(), Value::none());
    }
    for (name, order) in CLASS_ORDERS {
        let class = class_of(module, name)?;
        let mut class = class.borrow_mut();
        reorder(&mut class.attrs, order);
        if *name == "FrameSummary"
            && let Some(hash) = class.attrs.shift_remove("__hash__")
        {
            class.attrs.insert("__hash__".to_string(), hash);
        }
        class.bump_mutation_version();
    }

    {
        let mut m = module.borrow_mut();
        for (name, value) in [
            ("collections", collections),
            ("itertools", itertools),
            ("linecache", linecache),
            ("sys", sys),
            ("textwrap", textwrap),
            ("suppress", suppress),
            ("_sentinel", sentinel.clone()),
            ("_Anchors", anchors),
        ] {
            m.insert_attr(name.to_string(), value);
        }
        let head: Vec<String> = m
            .attrs
            .keys()
            .filter(|name| name.starts_with("__") && name.ends_with("__") && *name != "__all__")
            .cloned()
            .collect();
        let mut order: Vec<&str> = head.iter().map(String::as_str).collect();
        order.extend_from_slice(NAMESPACE_ORDER);
        reorder(&mut m.attrs, &order);
    }

    support::install_state(support::Generation {
        module: Rc::clone(module),
        sentinel,
    });
    Ok(())
}

pyrust_module! {
    constants {
        "__doc__" => Value::string(docs::MODULE_DOC),
        "__all__" => str_list(&ALL),
        "_cause_message" => Value::string(CAUSE_MESSAGE),
        "_context_message" => Value::string(CONTEXT_MESSAGE),
        "_RECURSIVE_CUTOFF" => Value::int(stack_summary::RECURSIVE_CUTOFF),
        "_WIDE_CHAR_SPECIFIERS" => Value::string(stack_summary::WIDE_CHAR_SPECIFIERS),
        "_MAX_CANDIDATE_ITEMS" => Value::int(exception::MAX_CANDIDATE_ITEMS),
        "_MAX_STRING_SIZE" => Value::int(exception::MAX_STRING_SIZE),
        "_MOVE_COST" => Value::int(exception::MOVE_COST),
        "_CASE_COST" => Value::int(exception::CASE_COST),
    }

    fn print_list(args) -> Result<Value> {
        print_list_entry(_interp, args)
    }

    fn format_list(args) -> Result<Value> {
        format_list_entry(_interp, args)
    }

    fn print_tb(args) -> Result<Value> {
        print_tb_entry(_interp, args)
    }

    fn format_tb(args) -> Result<Value> {
        format_tb_entry(_interp, args)
    }

    fn extract_tb(args) -> Result<Value> {
        extract_tb_entry(_interp, args)
    }

    fn _parse_value_tb(args) -> Result<Value> {
        parse_value_tb_entry(_interp, args)
    }

    fn print_exception(args) -> Result<Value> {
        print_exception_entry(_interp, args)
    }

    fn format_exception(args) -> Result<Value> {
        format_exception_entry(_interp, args)
    }

    fn format_exception_only(args) -> Result<Value> {
        format_exception_only_entry(_interp, args)
    }

    fn _format_final_exc_line(args) -> Result<Value> {
        format::format_final_exc_line(_interp, args)
    }

    fn _safe_string(args) -> Result<Value> {
        safe_string_entry(_interp, args)
    }

    fn print_exc(args) -> Result<Value> {
        print_exc_entry(_interp, args)
    }

    fn format_exc(args) -> Result<Value> {
        format_exc_entry(_interp, args)
    }

    fn print_last(args) -> Result<Value> {
        print_last_entry(_interp, args)
    }

    fn print_stack(args) -> Result<Value> {
        print_stack_entry(_interp, args)
    }

    fn format_stack(args) -> Result<Value> {
        format_stack_entry(_interp, args)
    }

    fn extract_stack(args) -> Result<Value> {
        extract_stack_entry(_interp, args)
    }

    fn clear_frames(args) -> Result<Value> {
        clear_frames_entry(_interp, args)
    }

    fn walk_stack(args) -> Result<Value> {
        stack_summary::walk_stack(_interp, args)
    }

    fn walk_tb(args) -> Result<Value> {
        stack_summary::walk_tb(_interp, args)
    }

    fn _walk_tb_with_full_positions(args) -> Result<Value> {
        stack_summary::walk_tb_with_full_positions(_interp, args)
    }

    fn _get_code_position(args) -> Result<Value> {
        stack_summary::get_code_position(_interp, args)
    }

    fn _byte_offset_to_character_offset(args) -> Result<Value> {
        stack_summary::byte_offset_to_character_offset(_interp, args)
    }

    fn _extract_caret_anchors_from_line_segment(args) -> Result<Value> {
        stack_summary::extract_caret_anchors_from_line_segment(_interp, args)
    }

    fn _display_width(args) -> Result<Value> {
        stack_summary::display_width(_interp, args)
    }

    fn _substitution_cost(args) -> Result<Value> {
        exception::substitution_cost(_interp, args)
    }

    fn _compute_suggestion_error(args) -> Result<Value> {
        exception::compute_suggestion_error(_interp, args)
    }

    fn _levenshtein_distance(args) -> Result<Value> {
        exception::levenshtein_distance(_interp, args)
    }

    class _Sentinel {
        constants {
            "__doc__" => Value::none(),
        }

        fn __repr__(args) -> Result<Value> {
            sentinel_repr(_interp, args)
        }
    }

    class FrameSummary {
        constants {
            "__doc__" => Value::string(docs::FRAME_SUMMARY_DOC),
            "__slots__" => Value::tuple(
                FRAME_SUMMARY_SLOTS.iter().map(Value::string).collect()
            ),
        }

        fn __init__(args) -> Result<Value> {
            frame_summary::init(_interp, args)
        }

        fn __eq__(args) -> Result<Value> {
            frame_summary::eq_method(_interp, args)
        }

        fn __getitem__(args) -> Result<Value> {
            frame_summary::getitem_method(_interp, args)
        }

        fn __iter__(args) -> Result<Value> {
            frame_summary::iter_method(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            frame_summary::repr_method(_interp, args)
        }

        fn __len__(args) -> Result<Value> {
            frame_summary::len_method(_interp, args)
        }

        #[getter("_original_line")]
        fn original_line(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            frame_summary::original_line(_interp, self_val.0)
        }

        #[getter("line")]
        fn line(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            frame_summary::line(_interp, self_val.0)
        }
    }

    class StackSummary("list") {
        constants {
            "__doc__" => Value::string(docs::STACK_SUMMARY_DOC),
        }

        #[classmethod]
        fn extract(args) -> Result<Value> {
            stack_summary::extract(_interp, args)
        }

        #[classmethod]
        fn _extract_from_extended_frame_gen(args) -> Result<Value> {
            stack_summary::extract_from_extended_frame_gen(_interp, args)
        }

        #[classmethod]
        fn from_list(args) -> Result<Value> {
            stack_summary::from_list(_interp, args)
        }

        fn format_frame_summary(args) -> Result<Value> {
            stack_summary::format_frame_summary(_interp, args)
        }

        fn format(args) -> Result<Value> {
            stack_summary::format(_interp, args)
        }
    }

    class _ExceptionPrintContext {
        constants {
            "__doc__" => Value::none(),
        }

        fn __init__(args) -> Result<Value> {
            format::ctx_init(_interp, args)
        }

        fn indent(args) -> Result<Value> {
            format::ctx_indent(_interp, args)
        }

        fn emit(args) -> Result<Value> {
            format::ctx_emit(_interp, args)
        }
    }

    class TracebackException {
        constants {
            "__doc__" => Value::string(docs::TRACEBACK_EXCEPTION_DOC),
            "__hash__" => Value::none(),
        }

        fn __init__(args) -> Result<Value> {
            exception::init(_interp, args)
        }

        #[classmethod]
        fn from_exception(args) -> Result<Value> {
            exception::from_exception(_interp, args)
        }

        fn _load_lines(args) -> Result<Value> {
            exception::load_lines(_interp, args)
        }

        fn __eq__(args) -> Result<Value> {
            exception::eq(_interp, args)
        }

        fn __str__(args) -> Result<Value> {
            exception::str_method(_interp, args)
        }

        fn format_exception_only(args) -> Result<Value> {
            format::format_exception_only(_interp, args)
        }

        fn _format_syntax_error(args) -> Result<Value> {
            format::format_syntax_error(_interp, args)
        }

        fn format(args) -> Result<Value> {
            format::format(_interp, args)
        }

        fn print(args) -> Result<Value> {
            format::print(_interp, args)
        }
    }
}
