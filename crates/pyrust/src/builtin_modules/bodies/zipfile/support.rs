//! Shared constants, per-interpreter `gil_local!` state, exception helpers,
//! and conversion utilities for the native `zipfile` module.

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_core::PyToPrimitive;

use crate::error::{PyError, Result};
use crate::interpreter::{Interpreter, lookup_exc_class};
use crate::value::{PyModule, Value, ValueKind};

pub(super) use crate::builtin_modules::bz2::support::{
    ClassRc, call, call_kw, compare, fill_view, getattr_opt, hasattr, int_i64, io_closed_error,
    method, repr_of, str_text, truthy, type_error, value_error, writable_view,
};

// ---------------------------------------------------------------------------
// Constants matching CPython 3.12.3 Lib/zipfile/__init__.py
// ---------------------------------------------------------------------------

pub(super) const ZIP_STORED: i64 = 0;
pub(super) const ZIP_DEFLATED: i64 = 8;
pub(super) const ZIP_BZIP2: i64 = 12;
pub(super) const ZIP_LZMA: i64 = 14;

pub(super) const ZIP64_LIMIT: i64 = (1_i64 << 31) - 1;
pub(super) const ZIP_FILECOUNT_LIMIT: i64 = (1_i64 << 16) - 1;
pub(super) const ZIP_MAX_COMMENT: i64 = (1_i64 << 16) - 1;

pub(super) const DEFAULT_VERSION: i64 = 20;
pub(super) const ZIP64_VERSION: i64 = 45;
pub(super) const BZIP2_VERSION: i64 = 46;
pub(super) const LZMA_VERSION: i64 = 63;
pub(super) const MAX_EXTRACT_VERSION: i64 = 63;

pub(super) const SIG_LOCAL_FILE_HEADER: &[u8; 4] = b"PK\x03\x04";
pub(super) const SIG_CENTRAL_DIR: &[u8; 4] = b"PK\x01\x02";
pub(super) const SIG_END_CENTRAL_DIR: &[u8; 4] = b"PK\x05\x06";
pub(super) const SIG_ZIP64_END_CENTRAL_DIR: &[u8; 4] = b"PK\x06\x06";
pub(super) const SIG_ZIP64_LOCATOR: &[u8; 4] = b"PK\x06\x07";
pub(super) const DD_SIGNATURE: u32 = 0x0807_4b50;

pub(super) const SIZE_LOCAL_HEADER: usize = 30;
pub(super) const SIZE_CENTRAL_DIR: usize = 46;
pub(super) const SIZE_END_CENTRAL_DIR: usize = 22;
pub(super) const SIZE_ZIP64_LOCATOR: usize = 20;
pub(super) const SIZE_ZIP64_END_CENTRAL_DIR: usize = 56;

pub(super) const MASK_ENCRYPTED: u16 = 1 << 0;
pub(super) const MASK_COMPRESS_OPTION_1: u16 = 1 << 1;
pub(super) const MASK_USE_DATA_DESCRIPTOR: u16 = 1 << 3;
pub(super) const MASK_COMPRESSED_PATCH: u16 = 1 << 5;
pub(super) const MASK_STRONG_ENCRYPTION: u16 = 1 << 6;
pub(super) const MASK_UTF_FILENAME: u16 = 1 << 11;

pub(super) const S_IFMT: i64 = 0o170000;
pub(super) const S_IFDIR: i64 = 0o040000;

// ---------------------------------------------------------------------------
// Per-interpreter state (`gil_local!`)
// ---------------------------------------------------------------------------

pub(super) struct State {
    pub(super) module: Rc<RefCell<PyModule>>,
    pub(super) decrypter_class: ClassRc,
    pub(super) text_wrapper_class: Option<ClassRc>,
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
    class_of(Some(val), name)
}

pub(super) fn decrypter_class() -> Result<ClassRc> {
    STATE
        .with(|slot| {
            slot.borrow()
                .as_ref()
                .map(|s| Rc::clone(&s.decrypter_class))
        })
        .ok_or_else(|| PyError::runtime("zipfile: module state is not initialised".into()))
}

pub(super) fn text_wrapper_class(interp: &mut Interpreter) -> Result<ClassRc> {
    if let Some(cls) = STATE.with(|slot| {
        slot.borrow()
            .as_ref()
            .and_then(|s| s.text_wrapper_class.clone())
    }) {
        return Ok(cls);
    }
    let io = interp.load_module("io")?;
    let cls = if let Ok(v) = interp.get_attr(&io, "TextIOWrapper") {
        class_of(Some(v), "io.TextIOWrapper")?
    } else {
        crate::builtin_modules::bz2::detached_text_io_wrapper_class(interp)?
    };
    STATE.with(|slot| {
        if let Some(state) = slot.borrow_mut().as_mut() {
            state.text_wrapper_class = Some(Rc::clone(&cls));
        }
    });
    Ok(cls)
}

pub(super) fn class_of(val: Option<Value>, name: &str) -> Result<ClassRc> {
    match val.as_ref().map(Value::kind) {
        Some(ValueKind::PyClass(cls)) => Ok(Rc::clone(cls)),
        _ => Err(PyError::runtime(format!("zipfile: {name} is not a class"))),
    }
}

// ---------------------------------------------------------------------------
// Exception helpers
// ---------------------------------------------------------------------------

pub(super) fn raise_mod_exc_msg(
    interp: &mut Interpreter,
    name: &str,
    msg: impl Into<String>,
) -> PyError {
    let msg = msg.into();
    match global(name) {
        Ok(class) => match call(interp, class, &[Value::string(msg)]) {
            Ok(exc) => PyError::raised(exc),
            Err(err) => err,
        },
        Err(err) => err,
    }
}

pub(super) fn bad_zip_file(interp: &mut Interpreter, msg: impl Into<String>) -> PyError {
    raise_mod_exc_msg(interp, "BadZipFile", msg)
}

pub(super) fn large_zip_file(interp: &mut Interpreter, msg: impl Into<String>) -> PyError {
    raise_mod_exc_msg(interp, "LargeZipFile", msg)
}

pub(super) fn key_error(msg: impl Into<String>) -> PyError {
    PyError::named("KeyError", msg.into())
}

pub(super) fn runtime_error(msg: impl Into<String>) -> PyError {
    PyError::named("RuntimeError", msg.into())
}

pub(super) fn not_implemented_error(msg: impl Into<String>) -> PyError {
    PyError::named("NotImplementedError", msg.into())
}

pub(super) fn file_not_found_error(msg: impl Into<String>) -> PyError {
    PyError::named("FileNotFoundError", msg.into())
}

pub(super) fn is_a_directory_error(msg: impl Into<String>) -> PyError {
    PyError::named("IsADirectoryError", msg.into())
}

pub(super) fn builtin_exc_class(name: &str) -> Result<ClassRc> {
    lookup_exc_class(name)
        .ok_or_else(|| PyError::runtime(format!("zipfile: missing builtin exception {name}")))
}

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

pub(super) fn is_instance_of(val: &Value, cls: &ClassRc) -> bool {
    let ValueKind::PyInstance(inst) = val.kind() else {
        return false;
    };
    let inst_cls = Rc::clone(&inst.borrow().class);
    crate::interpreter::class_is_subclass_of(&inst_cls, cls)
}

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

// ---------------------------------------------------------------------------
// Path, bytes, filename, timestamp, and attribute helpers
// ---------------------------------------------------------------------------

pub(super) fn is_pathlike_or_str(interp: &mut Interpreter, val: &Value) -> Result<bool> {
    if matches!(val.kind(), ValueKind::Str(_) | ValueKind::Bytes(_)) {
        return Ok(true);
    }
    hasattr(interp, val, "__fspath__")
}

pub(super) fn fspath_str(interp: &mut Interpreter, path: &Value) -> Result<String> {
    let os = interp.load_module("os")?;
    let p = method(interp, &os, "fspath", std::slice::from_ref(path))?;
    match p.kind() {
        ValueKind::Str(s) => Ok(s.to_string()),
        ValueKind::Bytes(b) => {
            let decoded = method(interp, &p, "decode", &[Value::string("utf-8")])
                .ok()
                .and_then(|v| str_text(&v));
            Ok(decoded.unwrap_or_else(|| String::from_utf8_lossy(b).into_owned()))
        }
        _ => Err(type_error(format!(
            "expected str, bytes or os.PathLike object, not {}",
            pyrust_core::py_value_display_name(&p)
        ))),
    }
}

pub(super) fn bytes_like(interp: &mut Interpreter, val: &Value) -> Result<Vec<u8>> {
    if let ValueKind::Bytes(raw) = val.kind() {
        return Ok(raw.to_vec());
    }
    if let Ok(cow) = crate::builtin_modules::_bz2::buffer_arg(interp, val) {
        return Ok(cow.into_owned());
    }
    let b = call(
        interp,
        Value::builtin_function("bytes"),
        std::slice::from_ref(val),
    )?;
    match b.kind() {
        ValueKind::Bytes(raw) => Ok(raw.to_vec()),
        _ => Err(type_error("a bytes-like object is required")),
    }
}

pub(super) fn extract_bytes_strict(val: &Value, what: &str) -> Result<Vec<u8>> {
    match val.kind() {
        ValueKind::Bytes(b) => Ok(b.to_vec()),
        _ => Err(type_error(format!(
            "{what}: expected bytes, got {}",
            pyrust_core::py_value_display_name(val)
        ))),
    }
}

pub(super) fn sanitize_filename(filename: &str) -> String {
    let mut s = match filename.find('\0') {
        Some(idx) => filename[..idx].to_string(),
        None => filename.to_string(),
    };
    let sep = std::path::MAIN_SEPARATOR;
    if sep != '/' && s.contains(sep) {
        s = s.replace(sep, "/");
    }
    s
}

pub(super) fn compressor_name(compress_type: i64) -> Option<&'static str> {
    match compress_type {
        ZIP_STORED => Some("store"),
        ZIP_DEFLATED => Some("deflate"),
        ZIP_BZIP2 => Some("bzip2"),
        ZIP_LZMA => Some("lzma"),
        _ => None,
    }
}

pub(super) fn date_time_tuple_from_val(
    interp: &mut Interpreter,
    val: &Value,
) -> Result<(i64, i64, i64, i64, i64, i64)> {
    let items = interp.collect_iterable(val)?;
    if items.len() < 6 {
        return Err(value_error("date_time must be a 6-tuple"));
    }
    Ok((
        int_i64(&items[0]).ok_or_else(|| type_error("an integer is required"))?,
        int_i64(&items[1]).ok_or_else(|| type_error("an integer is required"))?,
        int_i64(&items[2]).ok_or_else(|| type_error("an integer is required"))?,
        int_i64(&items[3]).ok_or_else(|| type_error("an integer is required"))?,
        int_i64(&items[4]).ok_or_else(|| type_error("an integer is required"))?,
        int_i64(&items[5]).ok_or_else(|| type_error("an integer is required"))?,
    ))
}

pub(super) fn encode_dos_date_time(dt: (i64, i64, i64, i64, i64, i64)) -> (u16, u16) {
    let dosdate = (((dt.0 - 1980) << 9) | (dt.1 << 5) | dt.2) as u16;
    let dostime = ((dt.3 << 11) | (dt.4 << 5) | (dt.5 / 2)) as u16;
    (dosdate, dostime)
}

pub(super) fn decode_dos_date_time(dosdate: u16, dostime: u16) -> (i64, i64, i64, i64, i64, i64) {
    let year = i64::from((dosdate >> 9) & 0x7F) + 1980;
    let month = i64::from((dosdate >> 5) & 0x0F);
    let day = i64::from(dosdate & 0x1F);
    let hour = i64::from((dostime >> 11) & 0x1F);
    let minute = i64::from((dostime >> 5) & 0x3F);
    let second = i64::from(dostime & 0x1F) * 2;
    (year, month, day, hour, minute, second)
}

pub(super) fn make_dt_tuple(dt: (i64, i64, i64, i64, i64, i64)) -> Value {
    Value::tuple(vec![
        Value::int(dt.0),
        Value::int(dt.1),
        Value::int(dt.2),
        Value::int(dt.3),
        Value::int(dt.4),
        Value::int(dt.5),
    ])
}

pub(super) fn current_localtime_tuple(interp: &mut Interpreter) -> Result<Value> {
    let time_mod = interp.load_module("time")?;
    let now = method(interp, &time_mod, "time", &[])?;
    let lt = method(interp, &time_mod, "localtime", &[now])?;
    let items = interp.collect_iterable(&lt)?;
    if items.len() >= 6 {
        Ok(Value::tuple(items[..6].to_vec()))
    } else {
        Ok(make_dt_tuple((1980, 1, 1, 0, 0, 0)))
    }
}

pub(super) fn warn_msg(interp: &mut Interpreter, msg: &str, stacklevel: i64) {
    if let Ok(warnings_mod) = interp.load_module("warnings") {
        let _ = method_kw(
            interp,
            &warnings_mod,
            "warn",
            &[Value::string(msg)],
            &[("stacklevel", Value::int(stacklevel))],
        );
    }
}

pub(super) fn set_attr(
    interp: &mut Interpreter,
    target: &Value,
    name: &str,
    val: Value,
) -> Result<()> {
    interp.assign_attr(target.clone(), name, val)
}

pub(super) fn attr_truthy(interp: &mut Interpreter, target: &Value, name: &str) -> Result<bool> {
    let val = interp.get_attr(target, name)?;
    truthy(interp, &val)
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

pub(super) fn get_attr_i64(interp: &mut Interpreter, target: &Value, name: &str) -> Result<i64> {
    let v = interp.get_attr(target, name)?;
    int_i64(&v).ok_or_else(|| type_error(format!("{name} must be an integer")))
}

pub(super) fn get_attr_u64(interp: &mut Interpreter, target: &Value, name: &str) -> Result<u64> {
    let v = interp.get_attr(target, name)?;
    if let Some(n) = int_i64(&v) {
        return u64::try_from(n).map_err(|_| value_error(format!("{name} must be non-negative")));
    }
    if let ValueKind::BigInt(bi) = v.kind() {
        return bi
            .to_u64()
            .ok_or_else(|| value_error(format!("{name} out of u64 range")));
    }
    Err(type_error(format!("{name} must be an integer")))
}

pub(super) fn get_attr_str(interp: &mut Interpreter, target: &Value, name: &str) -> Result<String> {
    let v = interp.get_attr(target, name)?;
    str_text(&v).ok_or_else(|| type_error(format!("{name} must be str")))
}

pub(super) fn get_attr_bytes(
    interp: &mut Interpreter,
    target: &Value,
    name: &str,
) -> Result<Vec<u8>> {
    let v = interp.get_attr(target, name)?;
    match v.kind() {
        ValueKind::Bytes(b) => Ok(b.to_vec()),
        _ => Err(type_error(format!("{name} must be bytes"))),
    }
}

pub(super) fn u64_to_value(n: u64) -> Value {
    if let Ok(i) = i64::try_from(n) {
        Value::int(i)
    } else {
        Value::bigint(num_bigint::BigInt::from(n))
    }
}

pub(super) fn decode_filename_bytes(
    interp: &mut Interpreter,
    raw: &[u8],
    flag_bits: u16,
    metadata_encoding: Option<&str>,
) -> Result<String> {
    if flag_bits & MASK_UTF_FILENAME != 0 {
        let bv = Value::bytes(raw.to_vec());
        let decoded = method(interp, &bv, "decode", &[Value::string("utf-8")])?;
        str_text(&decoded).ok_or_else(|| type_error("decoded filename must be str"))
    } else {
        let enc = metadata_encoding.unwrap_or("cp437");
        let bv = Value::bytes(raw.to_vec());
        if let Ok(decoded) = method(interp, &bv, "decode", &[Value::string(enc)])
            && let Some(s) = str_text(&decoded)
        {
            return Ok(s);
        }
        // Fallback if codec unavailable (e.g. latin-1 preserves raw bytes)
        let decoded = method(interp, &bv, "decode", &[Value::string("latin-1")])?;
        str_text(&decoded).ok_or_else(|| type_error("decoded filename must be str"))
    }
}
