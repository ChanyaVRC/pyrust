//! Interpreter plumbing of the native `subprocess` port: the per-interpreter
//! module state (the source's globals, read at call time), call and attribute
//! helpers, the `with` statement, the `os.fsencode` / `os.fsdecode`
//! conversions and CPython's error constructors.

use std::cell::RefCell;
use std::rc::Rc;

use crate::ast::BinaryOp;
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, value_type_name_str};
use crate::value::{PyModule, Value, ValueKind};

pub(super) use crate::builtin_modules::bz2::support::{
    call, call_kw, int_i64, repr_of, str_text, truthy, try_except, type_error, value_error,
};

// ---------------------------------------------------------------------------
// Per-interpreter state
// ---------------------------------------------------------------------------

/// What the native functions of the most recently imported `subprocess`
/// module share.
pub(super) struct Generation {
    /// The module namespace: the source's globals.
    pub(super) module: Rc<RefCell<PyModule>>,
}

// Per-interpreter state (`gil_local!`):
// (a) Why: native functions have no globals of their own.  The source reads
//     `Popen`, `CompletedProcess`, `CalledProcessError`, `TimeoutExpired`,
//     `PIPE`, `run`, `call`, `_time`, `os`, `sys`, ... through its module
//     namespace at call time, so patched globals take effect.
// (b) Each interpreter (GIL context) has its own slot.  A re-import replaces
//     the slot: the newest module generation is the one whose globals are
//     used.  The slot holds only the module, no user data.
pyrust_core::gil_local! {
    static STATE: RefCell<Option<Rc<Generation>>> = const { RefCell::new(None) };
}

pub(super) fn install_state(module: &Rc<RefCell<PyModule>>) {
    STATE.with(|slot| {
        *slot.borrow_mut() = Some(Rc::new(Generation {
            module: Rc::clone(module),
        }));
    });
}

fn generation() -> Result<Rc<Generation>> {
    STATE
        .with(|slot| slot.borrow().clone())
        .ok_or_else(|| PyError::runtime("subprocess: module is not initialised".into()))
}

/// A global of the `subprocess` module, read when the source reads it.
pub(super) fn global(name: &str) -> Result<Value> {
    let generation = generation()?;
    let value = generation.module.borrow().get_attr_value(name);
    value.ok_or_else(|| PyError::named("NameError", format!("name '{name}' is not defined")))
}

/// A module the source imported (`os`, `sys`, ...): its global, or a fresh
/// import when the global was deleted.
pub(super) fn imported(interp: &mut Interpreter, name: &str) -> Result<Value> {
    match global(name) {
        Ok(value) if matches!(value.kind(), ValueKind::PyModule(_)) => Ok(value),
        _ => interp.load_module(name),
    }
}

// ---------------------------------------------------------------------------
// Calls and attributes
// ---------------------------------------------------------------------------

/// `callee(*pos, **kw)` with owned keyword names.
pub(super) fn call_owned(
    interp: &mut Interpreter,
    callee: Value,
    pos: Vec<Value>,
    kw: Vec<(String, Value)>,
) -> Result<Value> {
    let mut expanded: Vec<ExpandedCallArg> = pos
        .into_iter()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    expanded.extend(kw.into_iter().map(|(name, value)| ExpandedCallArg {
        name: Some(name),
        value,
    }));
    interp.call_function_expanded(callee, &expanded)
}

/// `target.name`.
pub(super) fn attr(interp: &mut Interpreter, target: &Value, name: &str) -> Result<Value> {
    interp.get_attr(target, name)
}

/// `target.name = value`.
pub(super) fn set_attr(
    interp: &mut Interpreter,
    target: &Value,
    name: &str,
    value: Value,
) -> Result<()> {
    interp.assign_attr(target.clone(), name, value)
}

/// `target.name(*pos)`.
pub(super) fn method(
    interp: &mut Interpreter,
    target: &Value,
    name: &str,
    pos: &[Value],
) -> Result<Value> {
    let callee = interp.get_attr(target, name)?;
    call(interp, callee, pos)
}

/// `target.name(*pos, **kw)`.
pub(super) fn method_kw(
    interp: &mut Interpreter,
    target: &Value,
    name: &str,
    pos: &[Value],
    kw: &[(&str, Value)],
) -> Result<Value> {
    let callee = interp.get_attr(target, name)?;
    call_kw(interp, callee, pos, kw)
}

/// `builtins.<name>`.
pub(super) fn builtin(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let builtins = interp.load_module("builtins")?;
    interp.get_attr(&builtins, name)
}

/// `isinstance(value, cls)`.
pub(super) fn isinstance(interp: &mut Interpreter, value: &Value, cls: &Value) -> Result<bool> {
    let isinstance = builtin(interp, "isinstance")?;
    let result = call(interp, isinstance, &[value.clone(), cls.clone()])?;
    truthy(interp, &result)
}

/// `isinstance(value, int)` (`bool` and `int` subclasses included).
pub(super) fn is_int(value: &Value) -> bool {
    crate::builtin_modules::bz2::support::is_int(value)
}

/// `isinstance(value, str)`.
pub(super) fn is_str(value: &Value) -> bool {
    str_text(value).is_some()
}

/// `a == b`.
pub(super) fn py_eq(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<bool> {
    if let (Some(x), Some(y)) = (int_i64(a), int_i64(b))
        && matches!(a.kind(), ValueKind::Int(_) | ValueKind::Bool(_))
        && matches!(b.kind(), ValueKind::Int(_) | ValueKind::Bool(_))
    {
        return Ok(x == y);
    }
    let result = interp.eval_binary(a.clone(), BinaryOp::Eq, b.clone())?;
    truthy(interp, &result)
}

/// `a <op> b` as a truth value.
pub(super) fn compare(
    interp: &mut Interpreter,
    a: &Value,
    op: BinaryOp,
    b: &Value,
) -> Result<bool> {
    let result = interp.eval_binary(a.clone(), op, b.clone())?;
    truthy(interp, &result)
}

/// `fmt % (items...)`.
pub(super) fn percent(interp: &mut Interpreter, fmt: &str, items: Vec<Value>) -> Result<Value> {
    interp.eval_binary(Value::string(fmt), BinaryOp::Mod, Value::tuple(items))
}

/// `format(value)` (an f-string `{value}` field), as text.
pub(super) fn format_text(interp: &mut Interpreter, value: &Value) -> Result<String> {
    match value.kind() {
        ValueKind::Str(s) => return Ok(s.to_string()),
        ValueKind::Int(n) => return Ok(n.to_string()),
        ValueKind::None => return Ok("None".to_string()),
        ValueKind::Bool(b) => return Ok(if b { "True" } else { "False" }.to_string()),
        _ => {}
    }
    let format = builtin(interp, "format")?;
    let formatted = call(interp, format, std::slice::from_ref(value))?;
    Ok(str_text(&formatted).unwrap_or_default())
}

/// `type(value).__name__`.
pub(super) fn type_name(value: &Value) -> String {
    value_type_name_str(value).into_owned()
}

/// `a or b or ...`: the first truthy operand, else the last one.
pub(super) fn py_or(interp: &mut Interpreter, operands: Vec<Value>) -> Result<Value> {
    let mut last = Value::none();
    for operand in operands {
        if truthy(interp, &operand)? {
            return Ok(operand);
        }
        last = operand;
    }
    Ok(last)
}

/// A small exact `int` or `bool` as an `i64`.
pub(super) fn small_int(value: &Value) -> Option<i64> {
    match value.kind() {
        ValueKind::Int(n) => Some(n),
        ValueKind::Bool(b) => Some(i64::from(b)),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Time
// ---------------------------------------------------------------------------

/// `_time()` (`time.monotonic`), read through the module global.
pub(super) fn monotonic(interp: &mut Interpreter) -> Result<f64> {
    let clock = global("_time")?;
    let now = call(interp, clock, &[])?;
    seconds_of(interp, &now, || type_error("_time() must return a number"))
}

/// A real number as `f64`, or `err()` for anything else.
fn seconds_of(
    interp: &mut Interpreter,
    value: &Value,
    err: impl FnOnce() -> PyError,
) -> Result<f64> {
    match value.kind() {
        ValueKind::Float(f) => return Ok(f),
        ValueKind::Int(n) => return Ok(n as f64),
        ValueKind::Bool(b) => return Ok(f64::from(u8::from(b))),
        ValueKind::BigInt(_) | ValueKind::PyInstance(_) => {}
        _ => return Err(err()),
    }
    let float = builtin(interp, "float")?;
    let converted = match try_except(interp, "TypeError", |interp| {
        call(interp, float, std::slice::from_ref(value))
    })? {
        Ok(converted) => converted,
        Err(_) => return Err(err()),
    };
    match converted.kind() {
        ValueKind::Float(f) => Ok(f),
        _ => Err(err()),
    }
}

/// `_time() + timeout` as seconds: the timeout as `f64`, with the binary
/// operator's `TypeError` for anything that is not a real number.
pub(super) fn timeout_seconds(interp: &mut Interpreter, timeout: &Value) -> Result<f64> {
    seconds_of(interp, timeout, || {
        type_error(format!(
            "unsupported operand type(s) for +: 'float' and '{}'",
            type_name(timeout)
        ))
    })
}

// ---------------------------------------------------------------------------
// Exceptions
// ---------------------------------------------------------------------------

/// `OSError(errno, strerror[, filename])` of the subclass `class_name`.
pub(super) fn os_error(
    class_name: &'static str,
    errno: i64,
    strerror: &str,
    filename: Option<String>,
) -> PyError {
    PyError::new(pyrust_core::PyErrorKind::OsError {
        class_name,
        errno,
        strerror: strerror.to_string(),
        filename,
        filename2: None,
        winerror: None,
    })
}

/// `OSError(EBADF, 'Bad file descriptor')`.
pub(super) fn ebadf() -> PyError {
    os_error("OSError", 9, "Bad file descriptor", None)
}

/// `raise <global exception class>(*pos, **kw)`.
pub(super) fn raise_global(
    interp: &mut Interpreter,
    class_name: &str,
    pos: Vec<Value>,
    kw: Vec<(String, Value)>,
) -> PyError {
    let class = match global(class_name) {
        Ok(class) => class,
        Err(err) => return err,
    };
    match call_owned(interp, class, pos, kw) {
        Ok(exc) => PyError::raised(exc),
        Err(err) => err,
    }
}

/// A Python exception caught by [`catch`].
pub(super) struct Caught {
    pub(super) exc: Value,
    saved: Option<Vec<pyrust_core::FrameInfo>>,
}

impl Caught {
    /// Leaving the `except` clause: the traceback frames the exception
    /// captured are dropped and the earlier ones restored.
    pub(super) fn handled(self) {
        pyrust_core::reset_captured_error_frames();
        for frame in self.saved.into_iter().flatten().rev() {
            pyrust_core::record_traceback_frame(frame);
        }
    }

    /// A bare `raise`: the same exception propagates.
    pub(super) fn reraise(self) -> PyError {
        PyError::raised(self.exc)
    }

    /// `isinstance(exc, <builtin exception class>)`.
    pub(super) fn is(&self, name: &str) -> bool {
        exc_is_builtin(&self.exc, name)
    }
}

/// `try: f() except BaseException as exc:` — the exception object, to be
/// [`Caught::handled`] or [`Caught::reraise`]d.  VM control flow passes.
pub(super) fn catch<T>(
    interp: &mut Interpreter,
    f: impl FnOnce(&mut Interpreter) -> Result<T>,
) -> Result<std::result::Result<T, Caught>> {
    let saved = (pyrust_core::captured_error_frames_len() > 0)
        .then(pyrust_core::clone_captured_error_frames);
    match f(interp) {
        Ok(value) => Ok(Ok(value)),
        Err(err) => {
            let exc = interp.materialize_pyerror(err)?;
            Ok(Err(Caught { exc, saved }))
        }
    }
}

/// Whether the exception object `exc` is an instance of the builtin
/// exception class `name`.
pub(super) fn exc_is_builtin(exc: &Value, name: &str) -> bool {
    let Some(class) = crate::interpreter::lookup_exc_class(name) else {
        return false;
    };
    let ValueKind::PyInstance(instance) = exc.kind() else {
        return false;
    };
    let exc_class = Rc::clone(&instance.borrow().class);
    crate::interpreter::class_is_subclass_of(&exc_class, &class)
}

/// `with cm as target: body(target)`, calling `__exit__` with the exception
/// that `body` raised (which is re-raised unless `__exit__` returns a true
/// value, in which case `on_suppress` provides the result).
pub(super) fn with_statement<T>(
    interp: &mut Interpreter,
    cm: &Value,
    body: impl FnOnce(&mut Interpreter, &Value) -> Result<T>,
    on_suppress: impl FnOnce() -> Result<T>,
) -> Result<T> {
    let class = crate::interpreter::value_class(cm);
    let enter = interp.get_attr(&class, "__enter__")?;
    let exit = interp.get_attr(&class, "__exit__")?;
    let target = call(interp, enter, std::slice::from_ref(cm))?;
    match catch(interp, |interp| body(interp, &target))? {
        Ok(value) => {
            call(
                interp,
                exit,
                &[cm.clone(), Value::none(), Value::none(), Value::none()],
            )?;
            Ok(value)
        }
        Err(caught) => {
            let exc_type = crate::interpreter::value_class(&caught.exc);
            let tb = crate::builtin_modules::bz2::support::getattr_opt(
                interp,
                &caught.exc,
                "__traceback__",
            )?
            .unwrap_or_else(Value::none);
            let suppress = call(
                interp,
                exit,
                &[cm.clone(), exc_type, caught.exc.clone(), tb],
            )?;
            if truthy(interp, &suppress)? {
                caught.handled();
                on_suppress()
            } else {
                Err(caught.reraise())
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Paths and strings
// ---------------------------------------------------------------------------

/// `os.fsdecode(value)` (exact `str` fast path), through the `os` global.
pub(super) fn fsdecode(interp: &mut Interpreter, value: &Value) -> Result<Value> {
    if value.as_str().is_some() {
        return Ok(value.clone());
    }
    let os = imported(interp, "os")?;
    method(interp, &os, "fsdecode", std::slice::from_ref(value))
}

/// `os.fsencode(value)` as bytes (exact `bytes` / surrogate-free `str` fast
/// paths), through the `os` global.
#[cfg(unix)]
pub(super) fn fsencode(interp: &mut Interpreter, value: &Value) -> Result<Vec<u8>> {
    if let ValueKind::Bytes(bytes) = value.kind() {
        return Ok(bytes.as_slice().to_vec());
    }
    if let Some(text) = value.as_str()
        && !pyrust_core::str_has_surrogates(text)
    {
        return Ok(text.as_bytes().to_vec());
    }
    let os = imported(interp, "os")?;
    let encoded = method(interp, &os, "fsencode", std::slice::from_ref(value))?;
    match encoded.kind() {
        ValueKind::Bytes(bytes) => Ok(bytes.as_slice().to_vec()),
        _ => Err(type_error(format!(
            "expected str, bytes or os.PathLike object, not {}",
            type_name(value)
        ))),
    }
}

/// The text of a `str` produced by `os.fsdecode`.
pub(super) fn text(value: &Value) -> String {
    str_text(value).unwrap_or_default()
}
