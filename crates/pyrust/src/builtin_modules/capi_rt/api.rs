//! Phase 1A C-API: the host vtable the `pyrust_capi` shim forwards to, and the
//! scalar / `str` / `bytes` / `tuple` functions in it (modules and `PyErr_*`
//! live in `module.rs` and `errors.rs`).
//!
//! Reference semantics follow CPython 3.12: functions return *new* references
//! unless noted; a pointer that is documented as *borrowed* is kept alive by
//! anchoring the owned reference on the proxy it was read from.
#![cfg(feature = "capi")]

use std::ffi::{CStr, c_char, c_int, c_long, c_longlong, c_ulonglong, c_void};
use std::ptr::{null, null_mut};

use pyrust_core::PyErrorKind;

use super::bridge::{
    Head, decref, from_c, is_proxy_of_type, new_building_tuple, to_c, tuple_type, with_prefix,
};
use super::containers;
use super::errors::{
    py_err_clear, py_err_exception_matches, py_err_fetch, py_err_given_exception_matches,
    py_err_new_exception_with_doc, py_err_normalize_exception, py_err_occurred, py_err_print_ex,
    py_err_restore, py_err_set_object, py_err_set_string, py_err_warn_ex, py_err_write_unraisable,
    py_exception_get_cause, py_exception_get_traceback, py_exception_set_cause,
    py_exception_set_traceback, set_named, set_pyerror,
};
use super::lend::{entry, entry_interp};
use super::module::{
    py_module_add_object_ref, py_module_create2, py_module_exec_def, py_module_from_def_and_spec2,
    py_module_get_dict, py_module_get_name_object,
};
use crate::error::PyError;
use crate::interpreter::value_type_name_str;
use crate::value::{Value, ValueKind};

type Obj = *mut Head;
type Def = *mut c_void;

/// Mirrors `pyrust_capi::HostVTable`; slot order is the shim's `capi_table!`
/// order, its length is checked against `ShimData::vtable_len` at bootstrap.
#[repr(C)]
pub(super) struct HostVTable {
    py_get_version: extern "C" fn() -> *const c_char,
    py_module_create2: extern "C" fn(Def, c_int) -> Obj,
    py_module_from_def_and_spec2: extern "C" fn(Def, Obj, c_int) -> Obj,
    py_module_exec_def: extern "C" fn(Obj, Def) -> c_int,
    py_module_get_dict: extern "C" fn(Obj) -> Obj,
    py_module_add_object_ref: extern "C" fn(Obj, *const c_char, Obj) -> c_int,
    py_module_get_name_object: extern "C" fn(Obj) -> Obj,
    py_err_set_string: extern "C" fn(Obj, *const c_char),
    py_err_set_object: extern "C" fn(Obj, Obj),
    py_err_occurred: extern "C" fn() -> Obj,
    py_err_clear: extern "C" fn(),
    py_err_exception_matches: extern "C" fn(Obj) -> c_int,
    py_err_given_exception_matches: extern "C" fn(Obj, Obj) -> c_int,
    py_err_fetch: extern "C" fn(*mut Obj, *mut Obj, *mut Obj),
    py_err_restore: extern "C" fn(Obj, Obj, Obj),
    py_err_normalize_exception: extern "C" fn(*mut Obj, *mut Obj, *mut Obj),
    py_long_from_long: extern "C" fn(c_long) -> Obj,
    py_long_from_long_long: extern "C" fn(c_longlong) -> Obj,
    py_long_from_ssize_t: extern "C" fn(isize) -> Obj,
    py_long_from_unsigned_long_long: extern "C" fn(c_ulonglong) -> Obj,
    py_long_as_long: extern "C" fn(Obj) -> c_long,
    py_long_as_long_long: extern "C" fn(Obj) -> c_longlong,
    py_float_from_double: extern "C" fn(f64) -> Obj,
    py_float_as_double: extern "C" fn(Obj) -> f64,
    py_unicode_from_string: extern "C" fn(*const c_char) -> Obj,
    py_unicode_from_string_and_size: extern "C" fn(*const c_char, isize) -> Obj,
    py_unicode_as_utf8_and_size: extern "C" fn(Obj, *mut isize) -> *const c_char,
    py_unicode_as_utf8_string: extern "C" fn(Obj) -> Obj,
    py_bytes_from_string_and_size: extern "C" fn(*const c_char, isize) -> Obj,
    py_bytes_as_string: extern "C" fn(Obj) -> *mut c_char,
    py_bytes_size: extern "C" fn(Obj) -> isize,
    py_tuple_new: extern "C" fn(isize) -> Obj,
    py_tuple_size: extern "C" fn(Obj) -> isize,
    py_tuple_get_item: extern "C" fn(Obj, isize) -> Obj,
    py_tuple_set_item: extern "C" fn(Obj, isize, Obj) -> c_int,
    py_list_new: extern "C" fn(isize) -> Obj,
    py_list_size: extern "C" fn(Obj) -> isize,
    py_list_get_item: extern "C" fn(Obj, isize) -> Obj,
    py_list_set_item: extern "C" fn(Obj, isize, Obj) -> c_int,
    py_list_append: extern "C" fn(Obj, Obj) -> c_int,
    py_dict_new: extern "C" fn() -> Obj,
    py_dict_size: extern "C" fn(Obj) -> isize,
    py_dict_get_item_with_error: extern "C" fn(Obj, Obj) -> Obj,
    py_dict_set_item: extern "C" fn(Obj, Obj, Obj) -> c_int,
    py_dict_next: extern "C" fn(Obj, *mut isize, *mut Obj, *mut Obj) -> c_int,
    py_object_get_attr: extern "C" fn(Obj, Obj) -> Obj,
    py_object_set_attr: extern "C" fn(Obj, Obj, Obj) -> c_int,
    py_object_set_attr_string: extern "C" fn(Obj, *const c_char, Obj) -> c_int,
    py_object_call: extern "C" fn(Obj, Obj, Obj) -> Obj,
    py_object_call_object: extern "C" fn(Obj, Obj) -> Obj,
    py_object_call_no_args: extern "C" fn(Obj) -> Obj,
    py_object_str: extern "C" fn(Obj) -> Obj,
    py_object_repr: extern "C" fn(Obj) -> Obj,
    py_object_is_true: extern "C" fn(Obj) -> c_int,
    py_object_size: extern "C" fn(Obj) -> isize,
    py_object_rich_compare: extern "C" fn(Obj, Obj, c_int) -> Obj,
    py_object_hash: extern "C" fn(Obj) -> isize,
    py_object_get_item: extern "C" fn(Obj, Obj) -> Obj,
    py_object_set_item: extern "C" fn(Obj, Obj, Obj) -> c_int,
    py_object_del_item: extern "C" fn(Obj, Obj) -> c_int,
    py_object_is_instance: extern "C" fn(Obj, Obj) -> c_int,
    py_object_is_subclass: extern "C" fn(Obj, Obj) -> c_int,
    py_object_get_iter: extern "C" fn(Obj) -> Obj,
    py_iter_next: extern "C" fn(Obj) -> Obj,
    py_err_new_exception_with_doc: extern "C" fn(*const c_char, *const c_char, Obj, Obj) -> Obj,
    py_err_write_unraisable: extern "C" fn(Obj),
    py_err_warn_ex: extern "C" fn(Obj, *const c_char, isize) -> c_int,
    py_err_print_ex: extern "C" fn(c_int),
    py_exception_get_cause: extern "C" fn(Obj) -> Obj,
    py_exception_set_cause: extern "C" fn(Obj, Obj),
    py_exception_get_traceback: extern "C" fn(Obj) -> Obj,
    py_exception_set_traceback: extern "C" fn(Obj, Obj) -> c_int,
    proxy_dealloc: extern "C" fn(Obj),
}

pub(super) const VTABLE_LEN: usize = size_of::<HostVTable>() / size_of::<usize>();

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
    proxy_dealloc,
};

/// `tp_dealloc` of every proxy type.
extern "C" fn proxy_dealloc(op: Obj) {
    entry((), || {
        // SAFETY: the shim calls this when the count of proxy `op` hits zero.
        unsafe { super::bridge::dealloc(op) }
    });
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
    entry(-1, || as_c_long(op))
}

extern "C" fn long_as_long_long(op: Obj) -> c_longlong {
    entry(-1, || as_i64(op, "long long"))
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

/// `(int) op` as `i64`; sets the pending error and returns `-1` on failure.
fn as_i64(op: Obj, c_type: &str) -> i64 {
    let Some(v) = from_c(op) else {
        bad_argument();
        return -1;
    };
    match v.kind() {
        ValueKind::Int(n) => n,
        ValueKind::Bool(b) => i64::from(b),
        ValueKind::BigInt(_) => {
            set_named(
                "OverflowError",
                format!("Python int too large to convert to C {c_type}"),
            );
            -1
        }
        _ => {
            set_named(
                "TypeError",
                format!(
                    "'{}' object cannot be interpreted as an integer",
                    value_type_name_str(&v)
                ),
            );
            -1
        }
    }
}

fn as_c_long(op: Obj) -> c_long {
    let n = as_i64(op, "long");
    if n == -1 {
        return -1; // either the value or an error already pending
    }
    c_long::try_from(n).unwrap_or_else(|_| {
        set_named("OverflowError", "Python int too large to convert to C long");
        -1
    })
}

extern "C" fn long_from_unsigned(v: c_ulonglong) -> Obj {
    entry(null_mut(), || {
        to_c(&match i64::try_from(v) {
            Ok(n) => Value::int(n),
            Err(_) => Value::bigint(v.into()),
        })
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
        let is_str = from_c(op).is_some_and(|v| v.is_str());
        if !is_str {
            bad_argument();
            return null();
        }
        // SAFETY: `op` was just validated as a proxy (`from_c` rejects others).
        unsafe {
            with_prefix(op, |p| {
                if !size.is_null() {
                    *size = p.value().as_str().map_or(0, str::len) as isize;
                }
                p.text().cast::<c_char>().cast_const()
            })
        }
    })
}

extern "C" fn unicode_as_utf8_string(op: Obj) -> Obj {
    entry(null_mut(), || {
        match from_c(op).as_ref().and_then(Value::as_str) {
            Some(s) => to_c(&Value::bytes(s.as_bytes().to_vec())),
            None => {
                bad_argument();
                null_mut()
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
        let data = if s.is_null() {
            vec![0; len]
        } else {
            // SAFETY: C guarantees `size` readable bytes at `s`.
            unsafe { std::slice::from_raw_parts(s.cast::<u8>(), len) }.to_vec()
        };
        to_c(&Value::bytes(data))
    })
}

fn expect_bytes(op: Obj) -> bool {
    let Some(v) = from_c(op) else {
        bad_argument();
        return false;
    };
    let ok = v.as_bytes().is_some();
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
        if !expect_bytes(op) {
            return null_mut();
        }
        // SAFETY: `expect_bytes` validated `op` as a proxy.
        unsafe { with_prefix(op, |p| p.text().cast::<c_char>()) }
    })
}

extern "C" fn bytes_size(op: Obj) -> isize {
    entry(-1, || {
        if !expect_bytes(op) {
            return -1;
        }
        from_c(op)
            .and_then(|v| v.as_bytes().map(|b| b.len() as isize))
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
    if !is_proxy_of_type(op, tuple_type()) {
        set_named("SystemError", "bad argument to internal function");
        return None;
    }
    // SAFETY: `is_proxy_of_type` validated `op`.
    unsafe { with_prefix(op, |p| p.items().map(f)) }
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
        unsafe { with_prefix(op, |p| p.anchor(child)) }
    })
}

/// Steals the reference to `item`, also on failure.
extern "C" fn tuple_set_item(op: Obj, index: isize, item: Obj) -> c_int {
    entry(-1, || {
        if !is_proxy_of_type(op, tuple_type()) {
            set_named("SystemError", "bad argument to internal function");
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
