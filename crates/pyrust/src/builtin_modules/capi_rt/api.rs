//! Phase 1A C-API: the host vtable the `pyrust_capi` shim forwards to, and the
//! scalar / `str` / `bytes` / `tuple` functions in it (modules and `PyErr_*`
//! live in `module.rs` and `errors.rs`).
//!
//! Reference semantics follow CPython 3.12: functions return *new* references
//! unless noted; a pointer that is documented as *borrowed* is kept alive by
//! anchoring the owned reference on the proxy it was read from.
#![cfg(feature = "capi")]

use std::cell::RefCell;
use std::ffi::{CStr, c_char, c_int, c_long, c_longlong, c_ulong, c_ulonglong, c_void};
use std::ptr::{null, null_mut};

use num_traits::ToPrimitive;
use rustc_hash::FxHashMap;

use pyrust_core::PyErrorKind;

use super::abi::HostVTable;
use super::bridge::{
    Head, anchor, building_bytes, builtin_value, decref, from_c, incref, is_proxy,
    is_proxy_of_type, new_building_bytes, new_building_tuple, to_c, tuple_type, with_prefix,
};
use super::containers;
use super::errors::{
    py_err_clear, py_err_exception_matches, py_err_fetch, py_err_given_exception_matches,
    py_err_new_exception_with_doc, py_err_normalize_exception, py_err_occurred, py_err_print_ex,
    py_err_restore, py_err_set_object, py_err_set_string, py_err_warn_ex, py_err_write_unraisable,
    py_exception_get_cause, py_exception_get_traceback, py_exception_set_cause,
    py_exception_set_traceback, py_traceback_print, set_named, set_pyerror,
};
use super::gil;
use super::heap;
use super::lend::{entry, entry_interp};
use super::module::{
    py_cmethod_new, py_import_import, py_import_import_module, py_module_add_object_ref,
    py_module_create2, py_module_exec_def, py_module_from_def_and_spec2, py_module_get_dict,
    py_module_get_name_object,
};
use crate::builtin_modules::asyncio_rt::call_method;
use crate::builtin_modules::bz2::support::truthy;
use crate::builtin_modules::email_parseaddr::support::call_builtin;
use crate::error::{PyError, Result};
use crate::interpreter::{Interpreter, value_type_name_str};
use crate::value::{Value, ValueKind};

type Obj = *mut Head;

pub(super) static HOST_VTABLE: HostVTable = HostVTable {
    py_get_version: get_version,
    py_module_create2,
    py_module_from_def_and_spec2,
    py_module_exec_def,
    py_module_get_dict,
    py_module_add_object_ref,
    py_module_get_name_object,
    py_err_set_string,
    py_err_set_object,
    py_err_occurred,
    py_err_clear,
    py_err_exception_matches,
    py_err_given_exception_matches,
    py_err_fetch,
    py_err_restore,
    py_err_normalize_exception,
    py_long_from_long: long_from_long,
    py_long_from_long_long: long_from_long_long,
    py_long_from_ssize_t: long_from_ssize_t,
    py_long_from_unsigned_long_long: long_from_unsigned,
    py_long_as_long: long_as_long,
    py_long_as_long_long: long_as_long_long,
    py_float_from_double: float_from_double,
    py_float_as_double: float_as_double,
    py_unicode_from_string: unicode_from_string,
    py_unicode_from_string_and_size: unicode_from_string_and_size,
    py_unicode_as_utf8_and_size: unicode_as_utf8_and_size,
    py_unicode_as_utf8_string: unicode_as_utf8_string,
    py_bytes_from_string_and_size: bytes_from_string_and_size,
    py_bytes_as_string: bytes_as_string,
    py_bytes_size: bytes_size,
    py_tuple_new: tuple_new,
    py_tuple_size: tuple_size,
    py_tuple_get_item: tuple_get_item,
    py_tuple_set_item: tuple_set_item,
    py_list_new: containers::list_new,
    py_list_size: containers::list_size,
    py_list_get_item: containers::list_get_item,
    py_list_set_item: containers::list_set_item,
    py_list_append: containers::list_append,
    py_dict_new: containers::dict_new,
    py_dict_size: containers::dict_size,
    py_dict_get_item_with_error: containers::dict_get_item_with_error,
    py_dict_set_item: containers::dict_set_item,
    py_dict_next: containers::dict_next,
    py_object_get_attr: containers::object_get_attr,
    py_object_set_attr: containers::object_set_attr,
    py_object_set_attr_string: containers::object_set_attr_string,
    py_object_call: containers::object_call,
    py_object_call_object: containers::object_call_object,
    py_object_call_no_args: containers::object_call_no_args,
    py_object_str: containers::object_str,
    py_object_repr: containers::object_repr,
    py_object_is_true: containers::object_is_true,
    py_object_size: containers::object_size,
    py_object_rich_compare: containers::object_rich_compare,
    py_object_hash: containers::object_hash,
    py_object_get_item: containers::object_get_item,
    py_object_set_item: containers::object_set_item,
    py_object_del_item: containers::object_del_item,
    py_object_is_instance: containers::object_is_instance,
    py_object_is_subclass: containers::object_is_subclass,
    py_object_get_iter: containers::object_get_iter,
    py_iter_next: containers::iter_next,
    py_err_new_exception_with_doc,
    py_err_write_unraisable,
    py_err_warn_ex,
    py_err_print_ex,
    py_exception_get_cause,
    py_exception_set_cause,
    py_exception_get_traceback,
    py_exception_set_traceback,
    py_long_from_unsigned_long: long_from_unsigned_long,
    py_long_from_void_ptr: long_from_void_ptr,
    py_long_as_unsigned_long_long: long_as_unsigned_long_long,
    py_number_index: number_index,
    py_unicode_as_encoded_string: unicode_as_encoded_string,
    py_unicode_intern_in_place: unicode_intern_in_place,
    py_import_import,
    py_import_import_module,
    py_traceback_print,
    py_type_from_spec: heap::type_from_spec,
    py_type_get_slot: heap::type_get_slot,
    py_type_get_name: heap::type_get_name,
    py_type_get_qual_name: heap::type_get_qual_name,
    py_type_is_subtype: heap::type_is_subtype,
    py_type_generic_alloc: heap::type_generic_alloc,
    py_type_generic_new: heap::type_generic_new,
    py_cmethod_new,
    py_object_malloc: heap::object_malloc,
    py_object_free: heap::object_free,
    py_eval_save_thread: gil::eval_save_thread,
    py_eval_restore_thread: gil::eval_restore_thread,
    py_gilstate_ensure: gil::gilstate_ensure,
    py_gilstate_release: gil::gilstate_release,
    py_interpreter_state_get: gil::interpreter_state_get,
    py_interpreter_state_get_id: gil::interpreter_state_get_id,
    proxy_dealloc,
    type_get_flags,
};

/// `tp_dealloc` of every proxy type.
extern "C" fn proxy_dealloc(op: Obj) {
    entry((), || {
        // SAFETY: the shim calls this when the count of proxy `op` hits zero.
        unsafe { super::bridge::dealloc(op) }
    });
}

/// `PyType_GetFlags` of a class proxy (not a full `PyTypeObject`): the bits an
/// extension can test through the limited API, not CPython's whole flag word.
extern "C" fn type_get_flags(ty: Obj) -> c_ulong {
    entry_interp(0, |interp| {
        // A heap type of `PyType_FromSpec` has real flags; any other class is
        // only a proxy, so its flags are derived.
        heap::type_flags(ty).unwrap_or_else(|| class_flags(interp, ty).unwrap_or(0))
    })
}

fn class_flags(interp: &mut Interpreter, ty: Obj) -> Result<c_ulong> {
    const HEAPTYPE: c_ulong = 1 << 9;
    const BASETYPE: c_ulong = 1 << 10;
    const READY: c_ulong = 1 << 12;
    const HAVE_GC: c_ulong = 1 << 14;
    /// `Py_TPFLAGS_*_SUBCLASS` bit and the builtin it tests for.
    const SUBCLASS_BITS: [(c_ulong, &str); 8] = [
        (1 << 31, "type"),
        (1 << 30, "BaseException"),
        (1 << 24, "int"),
        (1 << 25, "list"),
        (1 << 26, "tuple"),
        (1 << 27, "bytes"),
        (1 << 28, "str"),
        (1 << 29, "dict"),
    ];
    let class = from_c(ty).ok_or_else(|| PyError::named("SystemError", "bad argument"))?;
    let builtins = interp.load_module("builtins")?;
    let name = interp.get_attr(&class, "__name__")?;
    // Builtin classes are static types in CPython; the rest are heap types.
    let is_builtin = name
        .as_str()
        .and_then(|n| interp.get_attr(&builtins, n).ok())
        .is_some_and(|b| b.is_identical_to(&class));
    let mut flags = READY | BASETYPE | if is_builtin { 0 } else { HEAPTYPE | HAVE_GC };
    for (bit, base) in SUBCLASS_BITS {
        let base = interp.get_attr(&builtins, base)?;
        let answer = call_builtin(interp, "issubclass", &[class.clone(), base])?;
        if truthy(interp, &answer)? {
            flags |= bit;
        }
    }
    Ok(flags)
}

extern "C" fn long_from_long(v: c_long) -> Obj {
    entry(null_mut(), || to_c(&Value::int(v.into())))
}

extern "C" fn long_from_long_long(v: c_longlong) -> Obj {
    entry(null_mut(), || to_c(&Value::int(v)))
}

extern "C" fn long_from_ssize_t(v: isize) -> Obj {
    entry(null_mut(), || to_c(&Value::int(v as i64)))
}

extern "C" fn long_as_long(op: Obj) -> c_long {
    entry_interp(-1, |interp| as_c_long(interp, op))
}

extern "C" fn long_as_long_long(op: Obj) -> c_longlong {
    entry_interp(-1, |interp| as_i64(interp, op, "long long"))
}

extern "C" fn float_from_double(v: f64) -> Obj {
    entry(null_mut(), || to_c(&Value::float(v)))
}

extern "C" fn get_version() -> *const c_char {
    c"3.12.3 (PyRust)".as_ptr()
}

/// `PyErr_BadArgument()`.
fn bad_argument() {
    set_named("TypeError", "bad argument type for built-in operation");
}

/// `op` as the `int` its `__index__` yields; sets the pending error and returns
/// `None` on failure.
fn index_of(interp: &mut Interpreter, op: Obj) -> Option<Value> {
    let Some(v) = from_c(op) else {
        bad_argument();
        return None;
    };
    match interp.try_value_to_index(&v) {
        Ok(Some(index)) => Some(index),
        Ok(None) => {
            set_named(
                "TypeError",
                format!(
                    "'{}' object cannot be interpreted as an integer",
                    value_type_name_str(&v)
                ),
            );
            None
        }
        Err(e) => {
            set_pyerror(interp, e);
            None
        }
    }
}

/// `(int) op` as `i64` (through `__index__`, like `PyLong_AsLong`); sets the
/// pending error and returns `-1` on failure.
fn as_i64(interp: &mut Interpreter, op: Obj, c_type: &str) -> i64 {
    let Some(index) = index_of(interp, op) else {
        return -1;
    };
    match index.kind() {
        ValueKind::Int(n) => n,
        ValueKind::Bool(b) => i64::from(b),
        _ => {
            set_named(
                "OverflowError",
                format!("Python int too large to convert to C {c_type}"),
            );
            -1
        }
    }
}

extern "C" fn number_index(op: Obj) -> Obj {
    entry_interp(null_mut(), |interp| {
        // The result is an exact `int` (not a `bool` or an `int` subclass).
        index_of(interp, op).map_or(null_mut(), |index| {
            to_c(&match builtin_value(&index).kind() {
                ValueKind::Bool(b) => Value::int(b.into()),
                _ => builtin_value(&index),
            })
        })
    })
}

fn as_c_long(interp: &mut Interpreter, op: Obj) -> c_long {
    let n = as_i64(interp, op, "long");
    if n == -1 {
        return -1; // either the value or an error already pending
    }
    c_long::try_from(n).unwrap_or_else(|_| {
        set_named("OverflowError", "Python int too large to convert to C long");
        -1
    })
}

fn from_u64(v: u64) -> Obj {
    entry(null_mut(), || {
        to_c(&match i64::try_from(v) {
            Ok(n) => Value::int(n),
            Err(_) => Value::bigint(v.into()),
        })
    })
}

extern "C" fn long_from_unsigned(v: c_ulonglong) -> Obj {
    from_u64(v)
}

extern "C" fn long_from_unsigned_long(v: c_ulong) -> Obj {
    from_u64(v.into())
}

extern "C" fn long_from_void_ptr(p: *mut c_void) -> Obj {
    from_u64(p as usize as u64)
}

/// Like CPython, only an `int` (no `__index__`) is accepted.
extern "C" fn long_as_unsigned_long_long(op: Obj) -> c_ulonglong {
    const FAIL: c_ulonglong = c_ulonglong::MAX;
    entry(FAIL, || {
        let Some(v) = from_c(op).map(|v| builtin_value(&v)) else {
            bad_argument();
            return FAIL;
        };
        let wide = match v.kind() {
            ValueKind::Int(n) => i128::from(n),
            ValueKind::Bool(b) => i128::from(b),
            ValueKind::BigInt(b) => b.to_i128().unwrap_or(i128::MAX),
            _ => {
                set_named("TypeError", "an integer is required");
                return FAIL;
            }
        };
        match c_ulonglong::try_from(wide) {
            Ok(n) => n,
            Err(_) if wide < 0 => {
                set_named("OverflowError", "can't convert negative int to unsigned");
                FAIL
            }
            Err(_) => {
                set_named("OverflowError", "int too big to convert");
                FAIL
            }
        }
    })
}

extern "C" fn float_as_double(op: Obj) -> f64 {
    entry_interp(-1.0, |interp| {
        let Some(v) = from_c(op) else {
            bad_argument();
            return -1.0;
        };
        match v.kind() {
            ValueKind::Float(f) => f,
            ValueKind::Int(n) => n as f64,
            ValueKind::Bool(b) => f64::from(u8::from(b)),
            ValueKind::BigInt(b) => {
                pyrust_core::bigint_to_float_or_overflow(b).unwrap_or_else(|e| {
                    set_pyerror(interp, e);
                    -1.0
                })
            }
            // An instance with `__float__` / `__index__` (`float()` applies both).
            ValueKind::PyInstance(_)
                if ["__float__", "__index__"]
                    .iter()
                    .any(|name| interp.get_attr(&v, name).is_ok()) =>
            {
                match call_builtin(interp, "float", std::slice::from_ref(&v)) {
                    Ok(f) => f.as_float().unwrap_or(-1.0),
                    Err(e) => {
                        set_pyerror(interp, e);
                        -1.0
                    }
                }
            }
            _ => {
                set_named(
                    "TypeError",
                    format!("must be real number, not {}", value_type_name_str(&v)),
                );
                -1.0
            }
        }
    })
}

// ── str ──────────────────────────────────────────────────────────────────────

/// Decodes `bytes` as UTF-8 or sets `UnicodeDecodeError`.
fn decode_utf8(interp: &mut crate::interpreter::Interpreter, bytes: &[u8]) -> Option<Value> {
    match std::str::from_utf8(bytes) {
        Ok(s) => Some(Value::string(s)),
        Err(e) => {
            let start = e.valid_up_to();
            let reason = match e.error_len() {
                None => "unexpected end of data",
                Some(_) if bytes[start] & 0xC0 == 0x80 => "invalid start byte",
                Some(_) => "invalid continuation byte",
            };
            set_pyerror(
                interp,
                PyError::new(PyErrorKind::UnicodeDecodeError {
                    encoding: "utf-8".to_string(),
                    object: bytes.to_vec(),
                    start,
                    end: start + e.error_len().unwrap_or(1).max(1),
                    reason: reason.to_string(),
                }),
            );
            None
        }
    }
}

extern "C" fn unicode_from_string(s: *const c_char) -> Obj {
    entry_interp(null_mut(), |interp| {
        // SAFETY: C passes a NUL-terminated string.
        let bytes = unsafe { CStr::from_ptr(s) }.to_bytes();
        decode_utf8(interp, bytes).map_or(null_mut(), |v| to_c(&v))
    })
}

extern "C" fn unicode_from_string_and_size(s: *const c_char, size: isize) -> Obj {
    entry_interp(null_mut(), |interp| {
        let Ok(len) = usize::try_from(size) else {
            set_named(
                "SystemError",
                "Negative size passed to PyUnicode_FromStringAndSize",
            );
            return null_mut();
        };
        if len == 0 {
            return to_c(&Value::string(""));
        }
        if s.is_null() {
            set_named(
                "SystemError",
                "NULL string passed to PyUnicode_FromStringAndSize",
            );
            return null_mut();
        }
        // SAFETY: C guarantees `size` readable bytes at `s`.
        let bytes = unsafe { std::slice::from_raw_parts(s.cast::<u8>(), len) };
        decode_utf8(interp, bytes).map_or(null_mut(), |v| to_c(&v))
    })
}

extern "C" fn unicode_as_utf8_and_size(op: Obj, size: *mut isize) -> *const c_char {
    entry(null(), || {
        let is_str = from_c(op).is_some_and(|v| builtin_value(&v).is_str());
        if !is_str {
            bad_argument();
            return null();
        }
        // SAFETY: `op` was just validated as a proxy (`from_c` rejects others).
        unsafe {
            with_prefix(op, |p| {
                if !size.is_null() {
                    *size = builtin_value(p.value()).as_str().map_or(0, str::len) as isize;
                }
                p.text().cast::<c_char>().cast_const()
            })
        }
    })
}

extern "C" fn unicode_as_utf8_string(op: Obj) -> Obj {
    entry(null_mut(), || {
        let str_value = from_c(op).map(|v| builtin_value(&v));
        match str_value.as_ref().and_then(Value::as_str) {
            Some(s) => to_c(&Value::bytes(s.as_bytes().to_vec())),
            None => {
                bad_argument();
                null_mut()
            }
        }
    })
}

/// `str.encode(encoding, errors)`; a NULL `encoding` means UTF-8.
extern "C" fn unicode_as_encoded_string(
    op: Obj,
    encoding: *const c_char,
    errors: *const c_char,
) -> Obj {
    entry_interp(null_mut(), |interp| {
        let Some(text) = from_c(op).filter(|v| builtin_value(v).is_str()) else {
            bad_argument();
            return null_mut();
        };
        // SAFETY: C passes NULL or NUL-terminated strings.
        let arg = |p: *const c_char, default: &str| {
            Value::string(if p.is_null() {
                default.to_string()
            } else {
                unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
            })
        };
        let args = [arg(encoding, "utf-8"), arg(errors, "strict")];
        match call_method(interp, &text, "encode", &args) {
            Ok(bytes) => to_c(&bytes),
            Err(e) => {
                set_pyerror(interp, e);
                null_mut()
            }
        }
    })
}

// Thread-local justification:
// (a) Why `gil_local!`: the table keeps proxies of `str` values, which are
//     `!Send` and live under the interpreter's GIL.
// (b) Isolation: independent interpreters on separate OS threads intern into
//     their own table.
pyrust_core::gil_local! {
    /// Interned text -> its canonical proxy (one owned reference, never released).
    static INTERNED: RefCell<FxHashMap<String, usize>> = RefCell::new(FxHashMap::default());
}

/// Replaces `*p` with the canonical `str` equal to it, so equal interned
/// strings are identical.
///
/// shortcut: interned strings are never freed (CPython frees them with their
/// last user); upgrade if an extension interns unboundedly many distinct strings.
extern "C" fn unicode_intern_in_place(p: *mut Obj) {
    entry((), || {
        // SAFETY: C passes a valid `PyObject **`.
        let op = unsafe { *p };
        let Some(text) = from_c(op).filter(Value::is_str) else {
            return; // only exact `str` is interned
        };
        let key = text.as_str().unwrap_or_default().to_string();
        let canonical = INTERNED.with(|t| {
            let mut t = t.borrow_mut();
            *t.entry(key).or_insert_with(|| {
                // SAFETY: `op` is a live proxy; the table takes its own reference.
                unsafe { incref(op) };
                op as usize
            })
        }) as Obj;
        if canonical != op {
            // SAFETY: `*p` was an owned reference; the replacement gets its own.
            unsafe {
                incref(canonical);
                *p = canonical;
                decref(op);
            }
        }
    })
}

// ── bytes ────────────────────────────────────────────────────────────────────

extern "C" fn bytes_from_string_and_size(s: *const c_char, size: isize) -> Obj {
    entry(null_mut(), || {
        let Ok(len) = usize::try_from(size) else {
            set_named(
                "SystemError",
                "Negative size passed to PyBytes_FromStringAndSize",
            );
            return null_mut();
        };
        if s.is_null() {
            return new_building_bytes(len);
        }
        // SAFETY: C guarantees `size` readable bytes at `s`.
        let data = unsafe { std::slice::from_raw_parts(s.cast::<u8>(), len) }.to_vec();
        to_c(&Value::bytes(data))
    })
}

fn expect_bytes(op: Obj) -> bool {
    let Some(v) = from_c(op) else {
        bad_argument();
        return false;
    };
    let ok = builtin_value(&v).as_bytes().is_some();
    if !ok {
        set_named(
            "TypeError",
            format!("expected bytes, {} found", value_type_name_str(&v)),
        );
    }
    ok
}

extern "C" fn bytes_as_string(op: Obj) -> *mut c_char {
    entry(null_mut(), || {
        // C fills a `PyBytes_FromStringAndSize(NULL, n)` buffer through this.
        if let Some((text, _)) = building_bytes(op) {
            return text.cast();
        }
        if !expect_bytes(op) {
            return null_mut();
        }
        // SAFETY: `expect_bytes` validated `op` as a proxy.
        unsafe { with_prefix(op, |p| p.text().cast::<c_char>()) }
    })
}

extern "C" fn bytes_size(op: Obj) -> isize {
    entry(-1, || {
        if let Some((_, len)) = building_bytes(op) {
            return len as isize;
        }
        if !expect_bytes(op) {
            return -1;
        }
        from_c(op)
            .and_then(|v| builtin_value(&v).as_bytes().map(|b| b.len() as isize))
            .unwrap_or(-1)
    })
}

// ── tuple ────────────────────────────────────────────────────────────────────

extern "C" fn tuple_new(size: isize) -> Obj {
    entry(null_mut(), || match usize::try_from(size) {
        Ok(n) => new_building_tuple(n),
        Err(_) => {
            set_named("SystemError", "bad argument to internal function");
            null_mut()
        }
    })
}

/// Runs `f` on the items of tuple proxy `op`, or sets `SystemError`.
fn with_items<R>(op: Obj, f: impl FnOnce(&[Value]) -> R) -> Option<R> {
    // SAFETY: `is_proxy` validated `op`.
    let result = is_proxy(op)
        .then(|| unsafe { with_prefix(op, |p| p.with_tuple_items(f)) })
        .flatten();
    if result.is_none() {
        set_named("SystemError", "bad argument to internal function");
    }
    result
}

extern "C" fn tuple_size(op: Obj) -> isize {
    entry(-1, || {
        with_items(op, |items| items.len() as isize).unwrap_or(-1)
    })
}

/// Returns a *borrowed* reference, kept alive by `op`.
extern "C" fn tuple_get_item(op: Obj, index: isize) -> Obj {
    entry(null_mut(), || {
        let Some(item) = with_items(op, |items| {
            usize::try_from(index)
                .ok()
                .and_then(|i| items.get(i).cloned())
        }) else {
            return null_mut();
        };
        let Some(item) = item else {
            set_named("IndexError", "tuple index out of range");
            return null_mut();
        };
        let child = to_c(&item);
        // SAFETY: `with_items` validated `op`.
        unsafe { anchor(op, (index as u64, false), child) }
    })
}

/// Steals the reference to `item`, also on failure.
extern "C" fn tuple_set_item(op: Obj, index: isize, item: Obj) -> c_int {
    entry(-1, || {
        if !is_proxy_of_type(op, tuple_type()) {
            set_named("SystemError", "bad argument to internal function");
            // SAFETY: the reference is stolen on failure too.
            unsafe { decref(item) };
            return -1;
        }
        let Some(value) = from_c(item) else {
            bad_argument();
            return -1;
        };
        // SAFETY: `op` was validated as a proxy above.
        let status = unsafe {
            with_prefix(op, |p| {
                let Some(items) = p.building_mut() else {
                    set_named("SystemError", "bad argument to internal function");
                    return -1;
                };
                match usize::try_from(index).ok().and_then(|i| items.get_mut(i)) {
                    Some(slot) => {
                        *slot = value;
                        0
                    }
                    None => {
                        set_named("IndexError", "tuple assignment index out of range");
                        -1
                    }
                }
            })
        };
        // SAFETY: the caller handed over one reference to `item`.
        unsafe { decref(item) };
        status
    })
}
