//! Interpreter plumbing, per-interpreter `gil_local!` state, exception helpers,
//! and conversion utilities for the native `tarfile` module.

use std::cell::RefCell;
use std::rc::Rc;

use crate::ast::BinaryOp;
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, lookup_exc_class};
use crate::value::{PyModule, Value, ValueKind};

pub(super) use crate::builtin_modules::bz2::support::{
    ClassRc, call, call_kw, compare, getattr_opt, hasattr, int_i64, io_closed_error, is_int,
    method, optional_ssize, read_result, repr_of, ssize_of, str_text, swallow, truthy, type_error,
    value_error,
};

// ---------------------------------------------------------------------------
// Constants matching CPython 3.12.3 Lib/tarfile.py
// ---------------------------------------------------------------------------

pub(super) const NUL: &[u8] = b"\x00";
pub(super) const BLOCKSIZE: usize = 512;
pub(super) const RECORDSIZE: usize = BLOCKSIZE * 20;
pub(super) const GNU_MAGIC: &[u8] = b"ustar  \x00";
pub(super) const POSIX_MAGIC: &[u8] = b"ustar\x0000";

pub(super) const LENGTH_NAME: usize = 100;
pub(super) const LENGTH_LINK: usize = 100;
pub(super) const LENGTH_PREFIX: usize = 155;

pub(super) const REGTYPE: &[u8] = b"0";
pub(super) const AREGTYPE: &[u8] = b"\x00";
pub(super) const LNKTYPE: &[u8] = b"1";
pub(super) const SYMTYPE: &[u8] = b"2";
pub(super) const CHRTYPE: &[u8] = b"3";
pub(super) const BLKTYPE: &[u8] = b"4";
pub(super) const DIRTYPE: &[u8] = b"5";
pub(super) const FIFOTYPE: &[u8] = b"6";
pub(super) const CONTTYPE: &[u8] = b"7";

pub(super) const GNUTYPE_LONGNAME: &[u8] = b"L";
pub(super) const GNUTYPE_LONGLINK: &[u8] = b"K";
pub(super) const GNUTYPE_SPARSE: &[u8] = b"S";

pub(super) const XHDTYPE: &[u8] = b"x";
pub(super) const XGLTYPE: &[u8] = b"g";
pub(super) const SOLARIS_XHDTYPE: &[u8] = b"X";

pub(super) const USTAR_FORMAT: i64 = 0;
pub(super) const GNU_FORMAT: i64 = 1;
pub(super) const PAX_FORMAT: i64 = 2;
pub(super) const DEFAULT_FORMAT: i64 = PAX_FORMAT;

pub(super) const SUPPORTED_TYPES: &[&[u8]] = &[
    REGTYPE,
    AREGTYPE,
    LNKTYPE,
    SYMTYPE,
    DIRTYPE,
    FIFOTYPE,
    CONTTYPE,
    CHRTYPE,
    BLKTYPE,
    GNUTYPE_LONGNAME,
    GNUTYPE_LONGLINK,
    GNUTYPE_SPARSE,
];

pub(super) const REGULAR_TYPES: &[&[u8]] = &[REGTYPE, AREGTYPE, CONTTYPE, GNUTYPE_SPARSE];

pub(super) const GNU_TYPES: &[&[u8]] = &[GNUTYPE_LONGNAME, GNUTYPE_LONGLINK, GNUTYPE_SPARSE];

pub(super) const PAX_FIELDS: &[&str] = &[
    "path", "linkpath", "size", "mtime", "uid", "gid", "uname", "gname",
];

pub(super) const PAX_NAME_FIELDS: &[&str] = &["path", "linkpath", "uname", "gname"];

// ---------------------------------------------------------------------------
// Per-interpreter state (`gil_local!`)
// ---------------------------------------------------------------------------

pub(super) struct State {
    pub(super) module: Rc<RefCell<PyModule>>,
    pub(super) keep_sentinel: Value,
    pub(super) tarfile_iter_class: ClassRc,
}

pyrust_core::gil_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

pub(super) fn install_state(state: State) {
    STATE.with(|slot| *slot.borrow_mut() = Some(state));
}

pub(super) fn global(name: &str) -> Result<Value> {
    STATE
        .with(|slot| {
            slot.borrow()
                .as_ref()
                .and_then(|state| state.module.borrow().get_attr_value(name))
        })
        .ok_or_else(|| PyError::named("NameError", format!("name '{name}' is not defined")))
}

pub(super) fn global_class(name: &str) -> Result<ClassRc> {
    let val = global(name)?;
    match val.kind() {
        ValueKind::PyClass(cls) => Ok(Rc::clone(cls)),
        _ => Err(PyError::runtime(format!("tarfile: {name} is not a class"))),
    }
}

pub(super) fn keep_sentinel() -> Result<Value> {
    STATE
        .with(|slot| slot.borrow().as_ref().map(|s| s.keep_sentinel.clone()))
        .ok_or_else(|| PyError::runtime("tarfile: module state is not initialised".into()))
}

pub(super) fn tarfile_iter_class() -> Result<ClassRc> {
    STATE
        .with(|slot| {
            slot.borrow()
                .as_ref()
                .map(|s| Rc::clone(&s.tarfile_iter_class))
        })
        .ok_or_else(|| PyError::runtime("tarfile: module state is not initialised".into()))
}

// ---------------------------------------------------------------------------
// Module & builtin exception helpers
// ---------------------------------------------------------------------------

pub(super) fn raise_class(interp: &mut Interpreter, class: Value, args: &[Value]) -> PyError {
    match call(interp, class, args) {
        Ok(exc) => PyError::raised(exc),
        Err(err) => err,
    }
}

pub(super) fn raise_mod_exc(interp: &mut Interpreter, name: &str, args: &[Value]) -> PyError {
    match global(name) {
        Ok(class) => raise_class(interp, class, args),
        Err(err) => err,
    }
}

pub(super) fn raise_mod_exc_msg(
    interp: &mut Interpreter,
    name: &str,
    msg: impl Into<String>,
) -> PyError {
    raise_mod_exc(interp, name, &[Value::string(msg.into())])
}

pub(super) fn os_error(msg: impl Into<String>) -> PyError {
    PyError::named("OSError", msg.into())
}

pub(super) fn key_error(msg: impl Into<String>) -> PyError {
    PyError::named("KeyError", msg.into())
}

/// Check if `err` is an instance of any class in `classes`.
pub(super) fn err_matches_classes(
    interp: &mut Interpreter,
    err: &PyError,
    classes: &[ClassRc],
) -> bool {
    let Ok(exc) = interp.materialize_pyerror(err.clone()) else {
        return false;
    };
    let ValueKind::PyInstance(instance) = exc.kind() else {
        return false;
    };
    let exc_class = Rc::clone(&instance.borrow().class);
    classes
        .iter()
        .any(|cls| crate::interpreter::class_is_subclass_of(&exc_class, cls))
}

/// `try: f() except tuple(classes):` returning `Ok(Err(pyerr))` when caught,
/// restoring captured traceback frames just like leaving an `except` handler.
pub(super) fn try_except_classes<T>(
    interp: &mut Interpreter,
    classes: &[ClassRc],
    f: impl FnOnce(&mut Interpreter) -> Result<T>,
) -> Result<std::result::Result<T, PyError>> {
    let saved = (pyrust_core::captured_error_frames_len() > 0)
        .then(pyrust_core::clone_captured_error_frames);
    let err = match f(interp) {
        Ok(val) => return Ok(Ok(val)),
        Err(err) => err,
    };
    if !err_matches_classes(interp, &err, classes) {
        return Err(err);
    }
    pyrust_core::reset_captured_error_frames();
    for frame in saved.into_iter().flatten().rev() {
        pyrust_core::record_traceback_frame(frame);
    }
    Ok(Err(err))
}

/// Extract `str(err)` from a `PyError` after materializing it.
pub(super) fn err_str(interp: &mut Interpreter, err: &PyError) -> String {
    if let Ok(exc) = interp.materialize_pyerror(err.clone())
        && let Ok(s) = call(interp, Value::builtin_function("str"), &[exc])
        && let Some(text) = str_text(&s)
    {
        return text;
    }
    err.to_string()
}

/// Extract `repr(err)` from a `PyError` after materializing it.
pub(super) fn err_repr(interp: &mut Interpreter, err: &PyError) -> String {
    if let Ok(exc) = interp.materialize_pyerror(err.clone())
        && let Ok(r) = repr_of(interp, &exc)
    {
        return r;
    }
    err.to_string()
}

pub(super) fn builtin_exc_class(name: &str) -> Result<ClassRc> {
    lookup_exc_class(name)
        .ok_or_else(|| PyError::runtime(format!("tarfile: missing builtin exception {name}")))
}

/// Check `isinstance(val, cls)`.
pub(super) fn is_instance_of(val: &Value, cls: &ClassRc) -> bool {
    let ValueKind::PyInstance(inst) = val.kind() else {
        return false;
    };
    let inst_cls = Rc::clone(&inst.borrow().class);
    crate::interpreter::class_is_subclass_of(&inst_cls, cls)
}

// ---------------------------------------------------------------------------
// Call / attribute / codec helpers
// ---------------------------------------------------------------------------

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

pub(super) fn method_truthy(
    interp: &mut Interpreter,
    target: &Value,
    name: &str,
    pos: &[Value],
) -> Result<bool> {
    let val = method(interp, target, name, pos)?;
    truthy(interp, &val)
}

pub(super) fn attr_truthy(interp: &mut Interpreter, target: &Value, name: &str) -> Result<bool> {
    let val = interp.get_attr(target, name)?;
    truthy(interp, &val)
}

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
    expanded.extend(kw.iter().map(|(name, value)| ExpandedCallArg {
        name: Some(name.clone()),
        value: value.clone(),
    }));
    interp.call_function_expanded(callee, &expanded)
}

pub(super) fn encode_str(
    interp: &mut Interpreter,
    s: &Value,
    encoding: &str,
    errors: &str,
) -> Result<Vec<u8>> {
    let res = method(
        interp,
        s,
        "encode",
        &[Value::string(encoding), Value::string(errors)],
    )?;
    read_result(interp, &res)
}

pub(super) fn decode_bytes(
    interp: &mut Interpreter,
    bytes: &[u8],
    encoding: &str,
    errors: &str,
) -> Result<String> {
    let res = method(
        interp,
        &Value::bytes(bytes.to_vec()),
        "decode",
        &[Value::string(encoding), Value::string(errors)],
    )?;
    str_text(&res).ok_or_else(|| type_error("decode() did not return a str"))
}

pub(super) fn is_str(val: &Value) -> bool {
    str_text(val).is_some()
}

pub(super) fn is_bytes(val: &Value) -> bool {
    match val.kind() {
        ValueKind::Bytes(_) => true,
        _ => crate::interpreter::builtin_data_backing(val)
            .is_some_and(|b| matches!(b.kind(), ValueKind::Bytes(_))),
    }
}

pub(super) fn bytes_vec(interp: &mut Interpreter, val: &Value) -> Result<Vec<u8>> {
    if let ValueKind::Bytes(b) = val.kind() {
        return Ok(b.as_slice().to_vec());
    }
    read_result(interp, val)
}

/// Convert `path` via `os.fspath(path)` into a `str` (decoding `bytes` via UTF-8
/// with surrogateescape if needed).
pub(super) fn fspath_to_str(interp: &mut Interpreter, path: &Value) -> Result<String> {
    if let Some(s) = str_text(path) {
        return Ok(s);
    }
    let os = interp.load_module("os")?;
    let p = method(interp, &os, "fspath", std::slice::from_ref(path))?;
    if let Some(s) = str_text(&p) {
        return Ok(s);
    }
    if is_bytes(&p) {
        let b = bytes_vec(interp, &p)?;
        return decode_bytes(interp, &b, "utf-8", "surrogateescape");
    }
    Err(type_error("expected str, bytes or os.PathLike object"))
}

/// `os.fspath(path)` returning the raw str or bytes Value.
pub(super) fn fspath_val(interp: &mut Interpreter, path: &Value) -> Result<Value> {
    if is_str(path) || is_bytes(path) {
        return Ok(path.clone());
    }
    let os = interp.load_module("os")?;
    method(interp, &os, "fspath", std::slice::from_ref(path))
}

/// `os.path.<func>(*args)`.
pub(super) fn os_path_call(interp: &mut Interpreter, func: &str, args: &[Value]) -> Result<Value> {
    let os = interp.load_module("os")?;
    let path_mod = interp.get_attr(&os, "path")?;
    method(interp, &path_mod, func, args)
}

/// `os.sep` as a Rust `String`.
pub(super) fn os_sep(interp: &mut Interpreter) -> Result<String> {
    let os = interp.load_module("os")?;
    let sep = interp.get_attr(&os, "sep")?;
    Ok(str_text(&sep).unwrap_or_else(|| std::path::MAIN_SEPARATOR.to_string()))
}

/// `builtins.callable(val)`.
pub(super) fn is_callable(interp: &mut Interpreter, val: &Value) -> Result<bool> {
    let res = call(
        interp,
        Value::builtin_function("callable"),
        std::slice::from_ref(val),
    )?;
    truthy(interp, &res)
}

/// `val is sentinel`.
pub(super) fn is_same(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<bool> {
    compare(interp, a, BinaryOp::Is, b)
}

/// Return `id(val)` as a `usize` (matching `builtins.id()`).
pub(super) fn py_id(interp: &mut Interpreter, val: &Value) -> Result<i64> {
    let id_val = call(
        interp,
        Value::builtin_function("id"),
        std::slice::from_ref(val),
    )?;
    Ok(int_i64(&id_val).unwrap_or(0))
}

/// Convert `val` to a `num_bigint::BigInt` via `int(val)` semantics (supports
/// `int`, `bool`, `float`, `BigInt`, and `__int__`).
pub(super) fn to_py_int(interp: &mut Interpreter, val: &Value) -> Result<Value> {
    if is_int(val) {
        return Ok(val.clone());
    }
    call(
        interp,
        Value::builtin_function("int"),
        std::slice::from_ref(val),
    )
}

pub(super) fn float_val(val: &Value) -> Option<f64> {
    match val.kind() {
        ValueKind::Float(f) => Some(f),
        _ => crate::interpreter::builtin_data_backing(val).and_then(|b| match b.kind() {
            ValueKind::Float(f) => Some(f),
            _ => None,
        }),
    }
}

pub(super) fn is_float(val: &Value) -> bool {
    float_val(val).is_some()
}

pub(super) fn class_of(value: Option<Value>, what: &str) -> Result<ClassRc> {
    match value.as_ref().map(Value::kind) {
        Some(ValueKind::PyClass(class)) => Ok(Rc::clone(class)),
        _ => Err(PyError::runtime(format!("tarfile: missing {what}"))),
    }
}
