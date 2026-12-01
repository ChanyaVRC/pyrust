//! SQLite C callbacks that call back into Python (`Modules/_sqlite/
//! connection.c`): user-defined functions, aggregates and window functions,
//! collations, and the authorizer / progress / trace hooks.
//!
//! Every callback runs inside an [`engine::with_callbacks`] scope opened by
//! the native code that called into SQLite.  Exceptions follow CPython:
//! function and aggregate errors become an SQLite error (`"user-defined
//! function raised exception"`) after `print_or_clear_traceback`, while a
//! collation error stays pending and is re-raised once the step returns.

use std::ffi::{c_char, c_int, c_uint, c_void};

use rusqlite::ffi;

use super::engine::{
    self, Exc, call, print_or_clear, set_pending_error, set_result, sqlite_exc, value_to_py,
    with_interp,
};
use crate::error::{PyError, Result};
use crate::interpreter::Interpreter;
use crate::value::{Value, ValueKind};

/// `callback_context`: the Python callable a registration refers to.
pub(super) struct CallbackCtx {
    pub(super) callable: Value,
}

impl CallbackCtx {
    pub(super) fn boxed(callable: Value) -> *mut c_void {
        Box::into_raw(Box::new(CallbackCtx { callable })).cast::<c_void>()
    }
}

/// `destructor_callback` (`xDestroy`).
pub(super) unsafe extern "C" fn destroy_ctx(ptr: *mut c_void) {
    if !ptr.is_null() {
        // SAFETY: `ptr` came from `CallbackCtx::boxed` and SQLite calls the
        // destructor exactly once.
        drop(unsafe { Box::from_raw(ptr.cast::<CallbackCtx>()) });
    }
}

/// The callable of the running function's context.
///
/// # Safety
/// `ctx` must be the context of a function registered with a `CallbackCtx`.
unsafe fn context_callable(ctx: *mut ffi::sqlite3_context) -> Option<Value> {
    // SAFETY: guaranteed by the caller.
    let data = unsafe { ffi::sqlite3_user_data(ctx) };
    if data.is_null() {
        return None;
    }
    // SAFETY: the user data is a live `CallbackCtx` until `xDestroy`.
    Some(unsafe { &*data.cast::<CallbackCtx>() }.callable.clone())
}

/// `set_sqlite_error`: turn a Python exception raised by a callback into the
/// SQLite error `msg` (or `NOMEM` / `TOOBIG`), then print or clear it.
///
/// # Safety
/// `ctx` must be the context of the running callback.
unsafe fn set_sqlite_error(
    interp: &mut Interpreter,
    ctx: *mut ffi::sqlite3_context,
    err: PyError,
    msg: &'static std::ffi::CStr,
    callable: &Value,
) {
    // SAFETY: `ctx` is valid for the duration of the callback.
    unsafe {
        if err.class_name_is("MemoryError") {
            ffi::sqlite3_result_error_nomem(ctx);
        } else if err.class_name_is("OverflowError") {
            ffi::sqlite3_result_error_toobig(ctx);
        } else {
            ffi::sqlite3_result_error(ctx, msg.as_ptr(), -1);
        }
    }
    print_or_clear(interp, err, callable);
}

/// Report an SQLite error without a Python exception (no interpreter scope).
///
/// # Safety
/// `ctx` must be the context of the running callback.
unsafe fn plain_error(ctx: *mut ffi::sqlite3_context, msg: &'static std::ffi::CStr) {
    // SAFETY: `ctx` is valid for the duration of the callback.
    unsafe { ffi::sqlite3_result_error(ctx, msg.as_ptr(), -1) };
}

/// `_pysqlite_build_py_params`.
///
/// # Safety
/// `argv` must hold `argc` valid values of the running callback.
unsafe fn build_params(argc: c_int, argv: *mut *mut ffi::sqlite3_value) -> Result<Vec<Value>> {
    let mut params = Vec::with_capacity(argc.max(0) as usize);
    for i in 0..argc.max(0) as usize {
        // SAFETY: guaranteed by the caller.
        params.push(unsafe { value_to_py(*argv.add(i))? });
    }
    Ok(params)
}

const FUNC_RAISED: &std::ffi::CStr = c"user-defined function raised exception";

/// `func_callback`.
pub(super) unsafe extern "C" fn func_callback(
    ctx: *mut ffi::sqlite3_context,
    argc: c_int,
    argv: *mut *mut ffi::sqlite3_value,
) {
    // SAFETY: SQLite passes the context of a `CallbackCtx` registration.
    let Some(callable) = (unsafe { context_callable(ctx) }) else {
        // SAFETY: `ctx` is valid for the duration of the callback.
        unsafe { plain_error(ctx, FUNC_RAISED) };
        return;
    };
    let handled = with_interp(|interp| {
        // SAFETY: `argv` holds `argc` values of this callback.
        let outcome = unsafe { build_params(argc, argv) }
            .and_then(|params| call(interp, callable.clone(), &params))
            // SAFETY: `ctx` is valid for the duration of the callback.
            .and_then(|result| unsafe { set_result(interp, ctx, &result) });
        if let Err(err) = outcome {
            // SAFETY: as above.
            unsafe { set_sqlite_error(interp, ctx, err, FUNC_RAISED, &callable) };
        }
    });
    if handled.is_none() {
        // SAFETY: as above.
        unsafe { plain_error(ctx, FUNC_RAISED) };
    }
}

/// The aggregate instance slot of the running aggregate (`PyObject **`).
///
/// # Safety
/// `ctx` must be the context of the running aggregate callback.
unsafe fn aggregate_slot(ctx: *mut ffi::sqlite3_context, alloc: bool) -> *mut *mut Value {
    let size = if alloc {
        std::mem::size_of::<*mut Value>() as c_int
    } else {
        0
    };
    // SAFETY: guaranteed by the caller; SQLite zero-fills a fresh allocation.
    unsafe { ffi::sqlite3_aggregate_context(ctx, size) }.cast::<*mut Value>()
}

const STEP_RAISED: &std::ffi::CStr = c"user-defined aggregate's 'step' method raised error";
const STEP_MISSING: &std::ffi::CStr = c"user-defined aggregate's 'step' method not defined";
const INIT_RAISED: &std::ffi::CStr = c"user-defined aggregate's '__init__' method raised error";

/// `step_callback` (aggregates and window functions).
pub(super) unsafe extern "C" fn step_callback(
    ctx: *mut ffi::sqlite3_context,
    argc: c_int,
    argv: *mut *mut ffi::sqlite3_value,
) {
    // SAFETY: SQLite passes the context of a `CallbackCtx` registration.
    let Some(callable) = (unsafe { context_callable(ctx) }) else {
        // SAFETY: `ctx` is valid for the duration of the callback.
        unsafe { plain_error(ctx, STEP_RAISED) };
        return;
    };
    let handled = with_interp(|interp| {
        // SAFETY: `ctx` is the running aggregate's context.
        let slot = unsafe { aggregate_slot(ctx, true) };
        if slot.is_null() {
            let err = PyError::named("MemoryError", String::new());
            // SAFETY: as above.
            unsafe { set_sqlite_error(interp, ctx, err, STEP_RAISED, &callable) };
            return;
        }
        // SAFETY: `slot` points at the aggregate's `*mut Value` cell.
        if unsafe { (*slot).is_null() } {
            match call(interp, callable.clone(), &[]) {
                // SAFETY: as above; the box is released by `final_callback`.
                Ok(instance) => unsafe { *slot = Box::into_raw(Box::new(instance)) },
                Err(err) => {
                    // SAFETY: as above.
                    unsafe { set_sqlite_error(interp, ctx, err, INIT_RAISED, &callable) };
                    return;
                }
            }
        }
        // SAFETY: the cell holds a live boxed instance.
        let instance = unsafe { (**slot).clone() };
        let method = match interp.get_attr(&instance, "step") {
            Ok(method) => method,
            Err(err) => {
                // SAFETY: as above.
                unsafe { set_sqlite_error(interp, ctx, err, STEP_MISSING, &callable) };
                return;
            }
        };
        // SAFETY: `argv` holds `argc` values of this callback.
        let outcome =
            unsafe { build_params(argc, argv) }.and_then(|params| call(interp, method, &params));
        if let Err(err) = outcome {
            // SAFETY: as above.
            unsafe { set_sqlite_error(interp, ctx, err, STEP_RAISED, &callable) };
        }
    });
    if handled.is_none() {
        // SAFETY: as above.
        unsafe { plain_error(ctx, STEP_RAISED) };
    }
}

const FINAL_RAISED: &std::ffi::CStr = c"user-defined aggregate's 'finalize' method raised error";
const FINAL_MISSING: &std::ffi::CStr = c"user-defined aggregate's 'finalize' method not defined";

/// `final_callback`.
pub(super) unsafe extern "C" fn final_callback(ctx: *mut ffi::sqlite3_context) {
    // SAFETY: `ctx` is the running aggregate's context; no allocation.
    let slot = unsafe { aggregate_slot(ctx, false) };
    // SAFETY: a non-NULL slot points at the aggregate's `*mut Value` cell.
    if slot.is_null() || unsafe { (*slot).is_null() } {
        // No rows matched, or `__init__` raised.
        return;
    }
    // SAFETY: the cell holds the box `step_callback` leaked; take it back.
    let instance = unsafe { Box::from_raw(*slot) };
    // SAFETY: as above.
    unsafe { *slot = std::ptr::null_mut() };
    // SAFETY: SQLite passes the context of a `CallbackCtx` registration.
    let callable = unsafe { context_callable(ctx) }.unwrap_or_else(Value::none);
    let handled = with_interp(|interp| {
        let outcome = interp
            .get_attr(&instance, "finalize")
            .and_then(|method| call(interp, method, &[]));
        let outcome = match outcome {
            // SAFETY: `ctx` is valid for the duration of the callback.
            Ok(result) => unsafe { set_result(interp, ctx, &result) },
            Err(err) => Err(err),
        };
        if let Err(err) = outcome {
            let msg = if err.class_name_is("AttributeError") {
                FINAL_MISSING
            } else {
                FINAL_RAISED
            };
            // SAFETY: as above.
            unsafe { set_sqlite_error(interp, ctx, err, msg, &callable) };
        }
    });
    if handled.is_none() {
        // SAFETY: as above.
        unsafe { plain_error(ctx, FINAL_RAISED) };
    }
    drop(instance);
}

const VALUE_RAISED: &std::ffi::CStr = c"user-defined aggregate's 'value' method raised error";
const VALUE_MISSING: &std::ffi::CStr = c"user-defined aggregate's 'value' method not defined";
const VALUE_RESULT: &std::ffi::CStr =
    c"unable to set result from user-defined aggregate's 'value' method";

/// `value_callback` (window functions).
pub(super) unsafe extern "C" fn value_callback(ctx: *mut ffi::sqlite3_context) {
    // SAFETY: SQLite passes the context of a `CallbackCtx` registration.
    let callable = unsafe { context_callable(ctx) }.unwrap_or_else(Value::none);
    let handled = with_interp(|interp| {
        // SAFETY: `ctx` is the running aggregate's context.
        let slot = unsafe { aggregate_slot(ctx, true) };
        // SAFETY: a non-NULL slot points at the aggregate's `*mut Value` cell.
        if slot.is_null() || unsafe { (*slot).is_null() } {
            // SAFETY: `ctx` is valid for the duration of the callback.
            unsafe { plain_error(ctx, VALUE_RAISED) };
            return;
        }
        // SAFETY: the cell holds a live boxed instance.
        let instance = unsafe { (**slot).clone() };
        match interp
            .get_attr(&instance, "value")
            .and_then(|method| call(interp, method, &[]))
        {
            Ok(result) => {
                // SAFETY: as above.
                if let Err(err) = unsafe { set_result(interp, ctx, &result) } {
                    // SAFETY: as above.
                    unsafe { set_sqlite_error(interp, ctx, err, VALUE_RESULT, &callable) };
                }
            }
            Err(err) => {
                let msg = if err.class_name_is("AttributeError") {
                    VALUE_MISSING
                } else {
                    VALUE_RAISED
                };
                // SAFETY: as above.
                unsafe { set_sqlite_error(interp, ctx, err, msg, &callable) };
            }
        }
    });
    if handled.is_none() {
        // SAFETY: as above.
        unsafe { plain_error(ctx, VALUE_RAISED) };
    }
}

const INVERSE_RAISED: &std::ffi::CStr = c"user-defined aggregate's 'inverse' method raised error";
const INVERSE_MISSING: &std::ffi::CStr = c"user-defined aggregate's 'inverse' method not defined";
const INVERSE_ARGS: &std::ffi::CStr =
    c"unable to build arguments for user-defined aggregate's 'inverse' method";

/// `inverse_callback` (window functions).
pub(super) unsafe extern "C" fn inverse_callback(
    ctx: *mut ffi::sqlite3_context,
    argc: c_int,
    argv: *mut *mut ffi::sqlite3_value,
) {
    // SAFETY: SQLite passes the context of a `CallbackCtx` registration.
    let callable = unsafe { context_callable(ctx) }.unwrap_or_else(Value::none);
    let handled = with_interp(|interp| {
        // SAFETY: `ctx` is the running aggregate's context.
        let slot = unsafe { aggregate_slot(ctx, true) };
        // SAFETY: a non-NULL slot points at the aggregate's `*mut Value` cell.
        if slot.is_null() || unsafe { (*slot).is_null() } {
            // SAFETY: `ctx` is valid for the duration of the callback.
            unsafe { plain_error(ctx, INVERSE_RAISED) };
            return;
        }
        // SAFETY: the cell holds a live boxed instance.
        let instance = unsafe { (**slot).clone() };
        let method = match interp.get_attr(&instance, "inverse") {
            Ok(method) => method,
            Err(err) => {
                // SAFETY: as above.
                unsafe { set_sqlite_error(interp, ctx, err, INVERSE_MISSING, &callable) };
                return;
            }
        };
        // SAFETY: `argv` holds `argc` values of this callback.
        let params = match unsafe { build_params(argc, argv) } {
            Ok(params) => params,
            Err(err) => {
                // SAFETY: as above.
                unsafe { set_sqlite_error(interp, ctx, err, INVERSE_ARGS, &callable) };
                return;
            }
        };
        if let Err(err) = call(interp, method, &params) {
            // SAFETY: as above.
            unsafe { set_sqlite_error(interp, ctx, err, INVERSE_RAISED, &callable) };
        }
    });
    if handled.is_none() {
        // SAFETY: as above.
        unsafe { plain_error(ctx, INVERSE_RAISED) };
    }
}

/// `collation_callback`: a Python error stays pending (and short-circuits
/// later comparisons of the same step) until the cursor re-raises it.
pub(super) unsafe extern "C" fn collation_callback(
    data: *mut c_void,
    len1: c_int,
    ptr1: *const c_void,
    len2: c_int,
    ptr2: *const c_void,
) -> c_int {
    if data.is_null() || engine::pending_error() {
        return 0;
    }
    // SAFETY: `data` is a live `CallbackCtx` until `xDestroy`.
    let callable = unsafe { &*data.cast::<CallbackCtx>() }.callable.clone();
    with_interp(|interp| {
        // SAFETY: SQLite passes `len` readable bytes at each pointer.
        let (left, right) =
            unsafe { (engine::raw_bytes(ptr1, len1), engine::raw_bytes(ptr2, len2)) };
        let outcome = engine::decode_text(left)
            .and_then(|a| Ok((a, engine::decode_text(right)?)))
            .and_then(|(a, b)| call(interp, callable, &[a, b]));
        match outcome {
            Ok(result) => collation_order(interp, &result),
            Err(err) => {
                set_pending_error(err);
                0
            }
        }
    })
    .unwrap_or(0)
}

/// `PyLong_AsLongAndOverflow` folded to `-1` / `0` / `1`; a non-integer
/// result compares equal.
fn collation_order(interp: &mut Interpreter, result: &Value) -> c_int {
    let index = match result.kind() {
        ValueKind::Int(_) | ValueKind::Bool(_) | ValueKind::BigInt(_) => Some(result.clone()),
        _ => interp.try_value_to_index(result).ok().flatten(),
    };
    pyrust_core::reset_captured_error_frames();
    match index.as_ref().map(Value::kind) {
        Some(ValueKind::Int(n)) => n.signum() as c_int,
        Some(ValueKind::Bool(b)) => c_int::from(b),
        Some(ValueKind::BigInt(big)) => {
            use num_traits::Signed;
            if big.is_negative() { -1 } else { 1 }
        }
        _ => 0,
    }
}

/// `authorizer_callback`.
pub(super) unsafe extern "C" fn authorizer_callback(
    data: *mut c_void,
    action: c_int,
    arg1: *const c_char,
    arg2: *const c_char,
    dbname: *const c_char,
    source: *const c_char,
) -> c_int {
    if data.is_null() {
        return ffi::SQLITE_DENY;
    }
    // SAFETY: `data` is the connection's live authorizer `CallbackCtx`.
    let callable = unsafe { &*data.cast::<CallbackCtx>() }.callable.clone();
    let opt = |p: *const c_char| {
        if p.is_null() {
            Value::none()
        } else {
            Value::string(engine::cstr_lossy(p))
        }
    };
    let args = [
        Value::int(i64::from(action)),
        opt(arg1),
        opt(arg2),
        opt(dbname),
        opt(source),
    ];
    with_interp(|interp| match call(interp, callable.clone(), &args) {
        Ok(result) => match result.kind() {
            ValueKind::Int(n) => match c_int::try_from(n) {
                Ok(rc) => rc,
                Err(_) => {
                    let err = PyError::named(
                        "OverflowError",
                        "Python int too large to convert to C int".to_string(),
                    );
                    print_or_clear(interp, err, &callable);
                    ffi::SQLITE_DENY
                }
            },
            ValueKind::Bool(b) => c_int::from(b),
            ValueKind::BigInt(_) => {
                let err = PyError::named(
                    "OverflowError",
                    "Python int too large to convert to C int".to_string(),
                );
                print_or_clear(interp, err, &callable);
                ffi::SQLITE_DENY
            }
            _ => match crate::interpreter::builtin_data_backing(&result).map(|b| b.as_int()) {
                Some(Some(n)) => c_int::try_from(n).unwrap_or(ffi::SQLITE_DENY),
                _ => ffi::SQLITE_DENY,
            },
        },
        Err(err) => {
            print_or_clear(interp, err, &callable);
            ffi::SQLITE_DENY
        }
    })
    .unwrap_or(ffi::SQLITE_DENY)
}

/// `progress_callback`: a truthy result (or an exception) aborts the query.
pub(super) unsafe extern "C" fn progress_callback(data: *mut c_void) -> c_int {
    if data.is_null() {
        return 0;
    }
    // SAFETY: `data` is the connection's live progress `CallbackCtx`.
    let callable = unsafe { &*data.cast::<CallbackCtx>() }.callable.clone();
    with_interp(|interp| {
        let outcome =
            call(interp, callable.clone(), &[]).and_then(|result| interp.truthy_value(&result));
        match outcome {
            Ok(abort) => c_int::from(abort),
            Err(err) => {
                print_or_clear(interp, err, &callable);
                -1
            }
        }
    })
    .unwrap_or(0)
}

/// `trace_callback` (`SQLITE_TRACE_STMT`).
pub(super) unsafe extern "C" fn trace_callback(
    kind: c_uint,
    data: *mut c_void,
    stmt: *mut c_void,
    sql: *mut c_void,
) -> c_int {
    if kind != ffi::SQLITE_TRACE_STMT as c_uint || data.is_null() {
        return 0;
    }
    // SAFETY: `data` is the connection's live trace `CallbackCtx`.
    let callable = unsafe { &*data.cast::<CallbackCtx>() }.callable.clone();
    with_interp(|interp| {
        // SAFETY: `stmt` is the statement being traced.
        let expanded = unsafe { ffi::sqlite3_expanded_sql(stmt.cast::<ffi::sqlite3_stmt>()) };
        let text = if expanded.is_null() {
            let err = sqlite_exc(
                Exc::DataError,
                "Expanded SQL string exceeds the maximum string length",
            );
            print_or_clear(interp, err, &callable);
            engine::cstr_lossy(sql.cast::<c_char>()).into_owned()
        } else {
            let text = engine::cstr_lossy(expanded).into_owned();
            // SAFETY: `sqlite3_expanded_sql` memory is released by the caller.
            unsafe { ffi::sqlite3_free(expanded.cast::<c_void>()) };
            text
        };
        if let Err(err) = call(interp, callable.clone(), &[Value::string(text)]) {
            print_or_clear(interp, err, &callable);
        }
    });
    0
}
