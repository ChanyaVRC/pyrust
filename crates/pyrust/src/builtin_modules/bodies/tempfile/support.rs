//! Module state and interpreter plumbing shared by the `tempfile` port.

use std::cell::RefCell;
use std::rc::Rc;

use crate::ast::BinaryOp;
use crate::builtin_modules::json::args::Sig;
use crate::error::{PyError, PyErrorKind, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, lookup_exc_class, value_type_name_str};
use crate::value::{PyClass, PyModule, Value, ValueKind};

pub(super) type ClassRc = Rc<RefCell<PyClass>>;

pub(super) const fn sig(
    qualname: &'static str,
    params: &'static [&'static str],
    defaults: usize,
    kwonly: &'static [&'static str],
) -> Sig {
    Sig {
        qualname,
        params,
        defaults,
        kwonly,
        var_kw: false,
    }
}

// ---------------------------------------------------------------------------
// Module state
// ---------------------------------------------------------------------------

pub(super) struct State {
    /// The module whose globals (`tempdir`, `template`, `_os`, ...) the
    /// native functions read at call time, as the source's functions do.
    pub(super) module: Rc<RefCell<PyModule>>,
    /// `_TemporaryFileCloser.cleanup`'s `unlink=_os.unlink` default, bound
    /// when the module was imported.
    pub(super) unlink: Value,
    /// Hidden class standing in for the `func_wrapper` closure of
    /// `_TemporaryFileWrapper.__getattr__`.
    pub(super) function_class: ClassRc,
    /// Hidden class standing in for the `onexc` closure of
    /// `TemporaryDirectory._rmtree`.
    pub(super) onexc_class: ClassRc,
    /// `_io.TextIOWrapper` for `SpooledTemporaryFile`'s in-memory text file,
    /// built on first use.
    pub(super) text_wrapper: Option<ClassRc>,
}

// Per-interpreter state (`gil_local!`):
// (a) Why: native functions have no globals of their own; every function of
//     the source reads module globals (`tempdir`, `template`,
//     `_name_sequence`, `_os`, the classes) at call time, and the closures of
//     the source are instances of hidden classes that are not reachable from
//     the module namespace.
// (b) Each interpreter (GIL context) has its own slot.  A re-import replaces
//     it: the newest module generation is the one whose globals are used.
pyrust_core::gil_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

pub(super) fn install_state(state: State) {
    STATE.with(|slot| *slot.borrow_mut() = Some(state));
}

fn with_state<R>(f: impl FnOnce(&mut State) -> R) -> Result<R> {
    STATE.with(|slot| {
        slot.borrow_mut()
            .as_mut()
            .map(f)
            .ok_or_else(|| PyError::runtime("tempfile: module state is not initialised".into()))
    })
}

pub(super) fn module_value() -> Result<Value> {
    with_state(|state| Value::py_module(Rc::clone(&state.module)))
}

/// A global of the `tempfile` module, read at call time like the source does.
pub(super) fn global(name: &str) -> Result<Value> {
    with_state(|state| state.module.borrow().get_attr_value(name))?
        .ok_or_else(|| PyError::named("NameError", format!("name '{name}' is not defined")))
}

/// `global <name>; <name> = value`.
pub(super) fn set_global(interp: &mut Interpreter, name: &str, value: Value) -> Result<()> {
    let module = module_value()?;
    interp.assign_attr(module, name, value)
}

pub(super) fn saved_unlink() -> Result<Value> {
    with_state(|state| state.unlink.clone())
}

pub(super) fn function_class() -> Result<ClassRc> {
    with_state(|state| Rc::clone(&state.function_class))
}

pub(super) fn onexc_class() -> Result<ClassRc> {
    with_state(|state| Rc::clone(&state.onexc_class))
}

/// The `_io.TextIOWrapper` class (the `bz2/text.rs` port of `textio.c`).
pub(super) fn text_wrapper_class(interp: &mut Interpreter) -> Result<ClassRc> {
    if let Some(class) = with_state(|state| state.text_wrapper.clone())? {
        return Ok(class);
    }
    let class = crate::builtin_modules::bz2::detached_text_io_wrapper_class(interp)?;
    with_state(|state| state.text_wrapper = Some(Rc::clone(&class)))?;
    Ok(class)
}

/// `_os.<name>`.
pub(super) fn os_attr(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let os = global("_os")?;
    interp.get_attr(&os, name)
}

/// `_os.path.<name>(*args)`.
pub(super) fn os_path_call(interp: &mut Interpreter, name: &str, args: &[Value]) -> Result<Value> {
    let path = os_attr(interp, "path")?;
    method(interp, &path, name, args)
}

/// `_os.<name>(*args)`.
pub(super) fn os_call(interp: &mut Interpreter, name: &str, args: &[Value]) -> Result<Value> {
    let callee = os_attr(interp, name)?;
    call(interp, callee, args)
}

/// `_os.name == 'nt'`.
pub(super) const fn windows() -> bool {
    cfg!(windows)
}

// ---------------------------------------------------------------------------
// Calls
// ---------------------------------------------------------------------------

pub(super) fn call_kw(
    interp: &mut Interpreter,
    callee: Value,
    pos: &[Value],
    kw: &[(&str, Value)],
) -> Result<Value> {
    let mut expanded: Vec<ExpandedCallArg> = pos
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    expanded.extend(kw.iter().map(|(name, value)| ExpandedCallArg {
        name: Some((*name).to_string()),
        value: value.clone(),
    }));
    interp.call_function_expanded(callee, &expanded)
}

pub(super) fn call(interp: &mut Interpreter, callee: Value, pos: &[Value]) -> Result<Value> {
    call_kw(interp, callee, pos, &[])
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

/// A builtin function (`next`, `isinstance`, ...) through the builtins
/// namespace.
pub(super) fn builtin(
    interp: &mut Interpreter,
    name: &'static str,
    pos: &[Value],
) -> Result<Value> {
    call(interp, Value::builtin_function(name), pos)
}

/// `try: f() except <builtin exception name>:` — `Ok(Err(error))` when the
/// raised exception matches.  A handled exception's captured traceback
/// frames are dropped, as leaving an `except` clause does.
pub(super) fn try_except<T>(
    interp: &mut Interpreter,
    names: &[&str],
    f: impl FnOnce(&mut Interpreter) -> Result<T>,
) -> Result<std::result::Result<T, PyError>> {
    let saved = (pyrust_core::captured_error_frames_len() > 0)
        .then(pyrust_core::clone_captured_error_frames);
    let error = match f(interp) {
        Ok(value) => return Ok(Ok(value)),
        Err(error) => error,
    };
    if !names.iter().any(|name| is_exception(interp, &error, name)) {
        return Err(error);
    }
    pyrust_core::reset_captured_error_frames();
    for frame in saved.into_iter().flatten().rev() {
        pyrust_core::record_traceback_frame(frame);
    }
    Ok(Err(error))
}

/// Whether `err` is an instance of the builtin exception class `name`.
pub(super) fn is_exception(interp: &mut Interpreter, err: &PyError, name: &str) -> bool {
    if let PyErrorKind::OsError { class_name, .. } = err.kind() {
        // Fast path for the errors this module raises itself.
        if *class_name == name || name == "OSError" {
            return true;
        }
    }
    let Some(class) = lookup_exc_class(name) else {
        return false;
    };
    let Ok(exc) = interp.materialize_pyerror(err.clone()) else {
        return false;
    };
    let ValueKind::PyInstance(instance) = exc.kind() else {
        return false;
    };
    let exc_class = Rc::clone(&instance.borrow().class);
    crate::interpreter::class_is_subclass_of(&exc_class, &class)
}

/// `isinstance(value, <builtin exception name>)` for an exception object.
pub(super) fn is_exception_value(value: &Value, name: &str) -> bool {
    let Some(class) = lookup_exc_class(name) else {
        return false;
    };
    let ValueKind::PyInstance(instance) = value.kind() else {
        return false;
    };
    let exc_class = Rc::clone(&instance.borrow().class);
    crate::interpreter::class_is_subclass_of(&exc_class, &class)
}

/// `getattr(obj, name)`, or `None` when the lookup raises `AttributeError`.
pub(super) fn getattr_opt(
    interp: &mut Interpreter,
    obj: &Value,
    name: &str,
) -> Result<Option<Value>> {
    match try_except(interp, &["AttributeError"], |interp| {
        interp.get_attr(obj, name)
    })? {
        Ok(value) => Ok(Some(value)),
        Err(_) => Ok(None),
    }
}

/// `hasattr(obj, name)`.
pub(super) fn hasattr(interp: &mut Interpreter, obj: &Value, name: &str) -> Result<bool> {
    Ok(getattr_opt(interp, obj, name)?.is_some())
}

pub(super) fn truthy(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    interp.truthy_value(value)
}

pub(super) fn attr_is_true(interp: &mut Interpreter, this: &Value, name: &str) -> Result<bool> {
    let value = interp.get_attr(this, name)?;
    truthy(interp, &value)
}

pub(super) fn set_attr(
    interp: &mut Interpreter,
    this: &Value,
    name: &str,
    value: Value,
) -> Result<()> {
    interp.assign_attr(this.clone(), name, value)
}

/// `a + b`.
pub(super) fn add(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<Value> {
    interp.eval_binary(a.clone(), BinaryOp::Add, b.clone())
}

/// `a == b`.
pub(super) fn equal(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<bool> {
    let result = interp.eval_binary(a.clone(), BinaryOp::Eq, b.clone())?;
    truthy(interp, &result)
}

/// `a > b`.
pub(super) fn greater(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<bool> {
    let result = interp.eval_binary(a.clone(), BinaryOp::Gt, b.clone())?;
    truthy(interp, &result)
}

/// `item in container`.
pub(super) fn contains(interp: &mut Interpreter, container: &Value, item: &Value) -> Result<bool> {
    let result = interp.eval_in(container.clone(), item.clone())?;
    truthy(interp, &result)
}

/// `isinstance(value, cls)`.
pub(super) fn isinstance(interp: &mut Interpreter, value: &Value, cls: &Value) -> Result<bool> {
    let result = builtin(interp, "isinstance", &[value.clone(), cls.clone()])?;
    truthy(interp, &result)
}

/// `repr(value)`.
pub(super) fn repr_of(interp: &mut Interpreter, value: &Value) -> Result<String> {
    crate::interpreter::render_value_repr(interp, value)
}

/// The builtin class `name` (`str`, `bytes`) as a value.
pub(super) fn primitive_class(name: &str) -> Result<Value> {
    crate::interpreter::primitive_class_by_name(name)
        .map(Value::py_class)
        .ok_or_else(|| PyError::runtime(format!("tempfile: missing builtin class {name}")))
}

// ---------------------------------------------------------------------------
// Arguments
// ---------------------------------------------------------------------------

/// The receiver of a method called with raw arguments.
pub(super) fn receiver<'a>(
    args: &'a [ExpandedCallArg],
    qualname: &str,
) -> Result<(&'a Value, &'a [ExpandedCallArg])> {
    match args.split_first() {
        Some((first, rest)) if first.name.is_none() => Ok((&first.value, rest)),
        _ => Err(type_error(format!(
            "{qualname}() missing 1 required positional argument: 'self'"
        ))),
    }
}

/// The `*args` of `def f(self, *args)`: keywords are refused with the
/// interpreter's wording.
pub(super) fn varargs(qualname: &str, args: &[ExpandedCallArg]) -> Result<Vec<Value>> {
    if let Some(name) = args.iter().find_map(|arg| arg.name.as_deref()) {
        return Err(type_error(format!(
            "{qualname}() got an unexpected keyword argument '{name}'"
        )));
    }
    Ok(args.iter().map(|arg| arg.value.clone()).collect())
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

pub(super) fn type_error(msg: impl Into<String>) -> PyError {
    PyError::named("TypeError", msg.into())
}

pub(super) fn value_error(msg: impl Into<String>) -> PyError {
    PyError::named("ValueError", msg.into())
}

pub(super) const EEXIST: i64 = 17;
pub(super) const ENOENT: i64 = 2;

/// `<class_name>(errno, strerror)`.
pub(super) fn os_error(
    class_name: &'static str,
    errno: i64,
    strerror: impl Into<String>,
) -> PyError {
    PyError::new(PyErrorKind::OsError {
        class_name,
        errno,
        strerror: strerror.into(),
        filename: None,
        filename2: None,
        winerror: None,
    })
}

// ---------------------------------------------------------------------------
// Paths
// ---------------------------------------------------------------------------

/// The return type `_infer_return_type` divines: `str` or `bytes`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum OutputType {
    Str,
    Bytes,
}

impl OutputType {
    pub(super) fn class(self) -> Result<Value> {
        primitive_class(match self {
            OutputType::Str => "str",
            OutputType::Bytes => "bytes",
        })
    }

    /// `output_type is bytes` for a type object passed by Python code.
    pub(super) fn of_class(value: &Value) -> Result<OutputType> {
        let bytes = primitive_class("bytes")?;
        let is_bytes = value.is_identical_to(&bytes)
            || matches!(value.kind(), ValueKind::BuiltinFunction("bytes"));
        Ok(if is_bytes {
            OutputType::Bytes
        } else {
            OutputType::Str
        })
    }

    /// `output_type()`: the empty suffix.
    pub(super) fn empty(self) -> Value {
        match self {
            OutputType::Str => Value::string(""),
            OutputType::Bytes => Value::bytes(Vec::new()),
        }
    }
}

/// The filesystem path of a `str` / `bytes` / `os.PathLike` value.
pub(super) fn fs_path(interp: &mut Interpreter, value: &Value) -> Result<std::path::PathBuf> {
    match value.kind() {
        ValueKind::Str(text) => Ok(std::path::PathBuf::from(text.to_string())),
        ValueKind::Bytes(raw) => Ok(bytes_path(raw)),
        _ => {
            let path = os_call(interp, "fspath", std::slice::from_ref(value))?;
            match path.kind() {
                ValueKind::Str(text) => Ok(std::path::PathBuf::from(text.to_string())),
                ValueKind::Bytes(raw) => Ok(bytes_path(raw)),
                _ => Err(type_error(format!(
                    "expected str, bytes or os.PathLike object, not {}",
                    value_type_name_str(value)
                ))),
            }
        }
    }
}

#[cfg(unix)]
fn bytes_path(raw: &[u8]) -> std::path::PathBuf {
    use std::os::unix::ffi::OsStrExt;
    std::path::PathBuf::from(std::ffi::OsStr::from_bytes(raw))
}

#[cfg(not(unix))]
fn bytes_path(raw: &[u8]) -> std::path::PathBuf {
    std::path::PathBuf::from(String::from_utf8_lossy(raw).into_owned())
}

/// The text a path value shows as an exception's `filename`.
pub(super) fn path_display(value: &Value) -> String {
    match value.kind() {
        ValueKind::Str(text) => text.to_string(),
        ValueKind::Bytes(raw) => String::from_utf8_lossy(raw).into_owned(),
        _ => value.repr_raw(),
    }
}
