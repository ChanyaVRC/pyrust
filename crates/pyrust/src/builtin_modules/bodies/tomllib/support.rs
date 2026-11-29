//! Interpreter plumbing of the native `tomllib` port: the per-interpreter
//! module state (the `TOMLDecodeError` class the parser raises and the
//! `datetime` classes `Lib/tomllib/_re.py` binds at import time), the
//! `cached_tz` cache, and CPython's exception chaining for the errors the
//! source raises inside `except` clauses.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use crate::error::{PyError, Result};
use crate::interpreter::{Interpreter, lookup_exc_class};
use crate::value::Value;

pub(super) use crate::builtin_modules::bz2::support::{
    call, call_kw, method, str_text, try_except,
};

// ---------------------------------------------------------------------------
// Per-interpreter state
// ---------------------------------------------------------------------------

/// What the native functions of the most recently imported `tomllib` share:
/// the classes the source's modules bind at import time.
pub(super) struct State {
    /// `tomllib.TOMLDecodeError` (`_parser.TOMLDecodeError`).
    pub(super) decode_error: Value,
    /// `from datetime import date, datetime, time, timedelta, timezone`.
    pub(super) date: Value,
    pub(super) datetime: Value,
    pub(super) time: Value,
    pub(super) timedelta: Value,
    pub(super) timezone: Value,
}

/// `cached_tz` (an unbounded `functools.lru_cache`) key: the offset sign
/// (`true` for `-`) and its two-digit hour and minute fields.
pub(super) type TzKey = (bool, u8, u8);

// Per-interpreter state (`gil_local!`):
// (a) Why: native functions have no module globals of their own.  `loads`
//     raises the module's `TOMLDecodeError` and builds `datetime` objects
//     from the classes bound when the module was imported (as `_parser.py` /
//     `_re.py` do), and `cached_tz` hands out the same `timezone` object for
//     the same offset on every call, like its `lru_cache`.
// (b) Each interpreter (GIL context) has its own slots.  A re-import
//     replaces the state and starts a fresh `cached_tz` cache, as freshly
//     executed `_parser` / `_re` modules would.  The cache only holds small
//     `timezone` objects, never parts of a parsed document.
pyrust_core::gil_local! {
    static STATE: RefCell<Option<Rc<State>>> = const { RefCell::new(None) };
    static TZ_CACHE: RefCell<HashMap<TzKey, Value>> = RefCell::new(HashMap::new());
}

pub(super) fn install_state(state: State) {
    STATE.with(|slot| *slot.borrow_mut() = Some(Rc::new(state)));
    TZ_CACHE.with(|cache| cache.borrow_mut().clear());
}

pub(super) fn state() -> Result<Rc<State>> {
    STATE
        .with(|slot| slot.borrow().clone())
        .ok_or_else(|| PyError::runtime("tomllib: module state is not initialised".into()))
}

pub(super) fn cached_tz(key: TzKey) -> Option<Value> {
    TZ_CACHE.with(|cache| cache.borrow().get(&key).cloned())
}

pub(super) fn cache_tz(key: TzKey, tz: Value) {
    TZ_CACHE.with(|cache| {
        cache.borrow_mut().insert(key, tz);
    });
}

// ---------------------------------------------------------------------------
// Exceptions
// ---------------------------------------------------------------------------

/// One active Python frame of a natively implemented `def` (see
/// `Interpreter::enter_native_frame`).
pub(super) fn frame(interp: &Interpreter) -> Result<impl Sized + use<>> {
    interp.enter_native_frame()
}

/// The exception CPython was handling where it raised a `TOMLDecodeError`
/// `from None`: it becomes the new exception's `__context__`.
pub(super) enum Context {
    /// `src[pos]` past the end of the document.
    IndexError,
    /// `BASIC_STR_ESCAPE_REPLACEMENTS[escape_id]` / a `NestedDict` lookup.
    KeyError(String),
    /// `src.index(expect, pos)` that found nothing.
    ValueError,
    /// An exception raised by Python code (`b.decode` lookup in `load`).
    Raised(PyError),
}

/// How a raised exception chains to the one being handled.
pub(super) enum Chain {
    /// Raised outside any `except` clause.
    None,
    /// `raise ... from None` while handling `Context`.
    FromNone(Context),
    /// `raise ... from e` while handling `e`.
    From(Value),
}

/// A new instance of the builtin exception class `name`.
pub(super) fn builtin_exception(
    interp: &mut Interpreter,
    name: &str,
    args: &[Value],
) -> Result<Value> {
    let class = lookup_exc_class(name)
        .ok_or_else(|| PyError::runtime(format!("tomllib: missing builtin {name}")))?;
    call(interp, Value::py_class(class), args)
}

fn context_exception(interp: &mut Interpreter, context: Context) -> Result<Value> {
    match context {
        Context::IndexError => builtin_exception(
            interp,
            "IndexError",
            &[Value::string("string index out of range")],
        ),
        Context::KeyError(key) => builtin_exception(interp, "KeyError", &[Value::string(key)]),
        Context::ValueError => builtin_exception(
            interp,
            "ValueError",
            &[Value::string("substring not found")],
        ),
        Context::Raised(err) => interp.materialize_pyerror(err),
    }
}

/// Apply `chain` to the freshly built exception `exc`.
pub(super) fn chain_exception(interp: &mut Interpreter, exc: &Value, chain: Chain) -> Result<()> {
    let (context, cause) = match chain {
        Chain::None => return Ok(()),
        Chain::FromNone(context) => (context_exception(interp, context)?, Value::none()),
        Chain::From(cause) => (cause.clone(), cause),
    };
    // The handled exception was itself raised while the caller of `loads`
    // may have been handling one: that becomes its implicit `__context__`.
    if let Some(outer) = interp.active_exception.clone()
        && !outer.is_identical_to(&context)
        && interp.get_attr(&context, "__context__")?.is_none()
    {
        interp.assign_attr(context.clone(), "__context__", outer)?;
    }
    interp.assign_attr(exc.clone(), "__context__", context)?;
    interp.assign_attr(exc.clone(), "__cause__", cause)?;
    interp.assign_attr(exc.clone(), "__suppress_context__", Value::bool_(true))
}

/// `raise TOMLDecodeError(msg)` with the module's class, chained per `chain`.
pub(super) fn decode_error(interp: &mut Interpreter, msg: String, chain: Chain) -> PyError {
    let raised = (|| {
        let class = state()?.decode_error.clone();
        let exc = call(interp, class, &[Value::string(msg)])?;
        chain_exception(interp, &exc, chain)?;
        Ok(PyError::raised(exc))
    })();
    raised.unwrap_or_else(|err| err)
}

pub(super) fn type_error(msg: impl Into<String>) -> PyError {
    PyError::named("TypeError", msg.into())
}

pub(super) fn value_error(msg: impl Into<String>) -> PyError {
    PyError::named("ValueError", msg.into())
}
