//! Phase 1B C-API: `PyList_*`, `PyDict_*`, the `PyObject_*` protocol calls and
//! `PyIter_Next`. Reference semantics follow CPython 3.12 as in `api.rs`: new
//! references unless noted, and a *borrowed* result is anchored on the proxy it
//! was read from.
#![cfg(feature = "capi")]

use std::ffi::{CStr, c_char, c_int};
use std::ptr::null_mut;

use super::bridge::{Head, Slot, anchor, builtin_value, decref, from_c, to_c};
use super::errors::set_pyerror;
use super::lend::{entry, entry_interp};
use crate::ast::BinaryOp;
use crate::builtin_modules::_pickle::support::dict_get;
use crate::builtin_modules::bz2::support::truthy;
use crate::builtin_modules::email_parseaddr::support::{call_builtin, next_item};
use crate::builtin_modules::operator::{delitem_value, getitem_value, setitem_value};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, key_to_value, value_type_name_str};
use crate::value::{PyDict, Value, ValueKind};

type Obj = *mut Head;

/// Runs `f` with the lent interpreter; an `Err` becomes the pending exception
/// and `fail` (the entry's error sentinel) is returned.
pub(super) fn run<R: Copy>(fail: R, f: impl FnOnce(&mut Interpreter) -> Result<R>) -> R {
    entry_interp(fail, |interp| {
        f(interp).unwrap_or_else(|err| {
            set_pyerror(interp, err);
            fail
        })
    })
}

fn bad_internal_call() -> PyError {
    PyError::named("SystemError", "bad argument to internal function")
}

/// The value behind the `PyObject*` `op`.
pub(super) fn arg(op: Obj) -> Result<Value> {
    from_c(op).ok_or_else(bad_internal_call)
}

/// [`arg`] restricted to values accepted by `is` (`list` / `dict`, subclass
/// instances included, as the builtin value behind them).
pub(super) fn typed(op: Obj, is: fn(&Value) -> bool) -> Result<Value> {
    arg(op)
        .ok()
        .map(|v| builtin_value(&v))
        .filter(is)
        .ok_or_else(bad_internal_call)
}

/// A *borrowed* pointer to `child`, kept alive by the proxy `parent` while it
/// sits in `slot`.
///
/// # Safety
/// `parent` must be a proxy, i.e. the result of [`typed`] / [`arg`] on a
/// non-singleton.
unsafe fn borrowed(parent: Obj, slot: Slot, child: &Value) -> Obj {
    // SAFETY: caller contract.
    unsafe { anchor(parent, slot, to_c(child)) }
}

// ── list ─────────────────────────────────────────────────────────────────────

pub(super) extern "C" fn list_new(size: isize) -> Obj {
    run(null_mut(), |_| {
        let n = usize::try_from(size).map_err(|_| bad_internal_call())?;
        // The slots are `None` until `PyList_SetItem` fills them.
        Ok(to_c(&Value::list(vec![Value::none(); n])))
    })
}

pub(super) extern "C" fn list_size(op: Obj) -> isize {
    run(-1, |_| {
        Ok(typed(op, Value::is_list)?.list_with(Vec::len).unwrap_or(0) as isize)
    })
}

/// Returns a *borrowed* reference, kept alive by `op`.
pub(super) extern "C" fn list_get_item(op: Obj, index: isize) -> Obj {
    run(null_mut(), |_| {
        let list = typed(op, Value::is_list)?;
        let item = usize::try_from(index)
            .ok()
            .and_then(|i| list.list_with(|items| items.get(i).cloned()).flatten())
            .ok_or_else(|| PyError::named("IndexError", "list index out of range"))?;
        // SAFETY: `typed` validated `op` as a proxy.
        Ok(unsafe { borrowed(op, (index as u64, false), &item) })
    })
}

/// Steals the reference to `item`, also on failure.
pub(super) extern "C" fn list_set_item(op: Obj, index: isize, item: Obj) -> c_int {
    entry(-1, || {
        let status = run(-1, |_| {
            let (list, value) = (typed(op, Value::is_list)?, arg(item)?);
            // The old element is dropped after the list borrow ended: its
            // `__del__` may touch the list.
            let _old = usize::try_from(index)
                .ok()
                .and_then(|i| {
                    list.list_with_mut(|items| {
                        items.get_mut(i).map(|slot| std::mem::replace(slot, value))
                    })
                    .flatten()
                })
                .ok_or_else(|| {
                    PyError::named("IndexError", "list assignment index out of range")
                })?;
            Ok(0)
        });
        // SAFETY: the caller handed over one reference to `item`.
        unsafe { decref(item) };
        status
    })
}

/// Does not steal `item`.
pub(super) extern "C" fn list_append(op: Obj, item: Obj) -> c_int {
    run(-1, |_| {
        typed(op, Value::is_list)?.list_push(arg(item)?)?;
        Ok(0)
    })
}

// ── dict ─────────────────────────────────────────────────────────────────────

pub(super) extern "C" fn dict_new() -> Obj {
    run(null_mut(), |_| Ok(to_c(&Value::dict(PyDict::default()))))
}

pub(super) extern "C" fn dict_size(op: Obj) -> isize {
    run(-1, |_| {
        Ok(typed(op, Value::is_dict)?.dict_len().unwrap_or(0) as isize)
    })
}

/// Returns a *borrowed* reference (kept alive by `op`), or NULL *without* an
/// exception when the key is absent.
pub(super) extern "C" fn dict_get_item_with_error(op: Obj, key: Obj) -> Obj {
    run(null_mut(), |interp| {
        let (dict, key) = (typed(op, Value::is_dict)?, arg(key)?);
        Ok(match dict_get(interp, &dict, &key)? {
            // SAFETY: `typed` validated `op` as a proxy.
            Some(value) => unsafe { borrowed(op, (key.raw_bits(), false), &value) },
            None => null_mut(),
        })
    })
}

/// Does not steal `key` or `value`.
pub(super) extern "C" fn dict_set_item(op: Obj, key: Obj, value: Obj) -> c_int {
    run(-1, |interp| {
        let dict = typed(op, Value::is_dict)?;
        setitem_value(interp, dict, arg(key)?, arg(value)?)?;
        Ok(0)
    })
}

/// `*key` / `*value` are *borrowed* references kept alive by `op`; either
/// out-pointer may be NULL.
pub(super) extern "C" fn dict_next(
    op: Obj,
    pos: *mut isize,
    key: *mut Obj,
    value: *mut Obj,
) -> c_int {
    run(0, |_| {
        let dict = typed(op, Value::is_dict)?;
        // SAFETY: C passes a valid `Py_ssize_t *`.
        let Ok(at) = usize::try_from(unsafe { *pos }) else {
            return Ok(0);
        };
        let entry = dict
            .dict_with(|d| {
                d.get_index(at)
                    .map(|(k, v)| (key_to_value(k.clone()), v.clone()))
            })
            .flatten();
        let Some((k, v)) = entry else {
            return Ok(0);
        };
        // SAFETY: `typed` validated `op` as a proxy; out-pointers are valid
        // when non-NULL (C contract).
        unsafe {
            *pos = at as isize + 1;
            if !key.is_null() {
                *key = borrowed(op, (k.raw_bits(), true), &k);
            }
            if !value.is_null() {
                *value = borrowed(op, (k.raw_bits(), false), &v);
            }
        }
        Ok(1)
    })
}

// ── object protocol ──────────────────────────────────────────────────────────

fn attr_name(op: Obj) -> Result<String> {
    let name = arg(op)?;
    name.as_str().map(str::to_string).ok_or_else(|| {
        PyError::named(
            "TypeError",
            format!(
                "attribute name must be string, not '{}'",
                value_type_name_str(&name)
            ),
        )
    })
}

pub(super) extern "C" fn object_get_attr(o: Obj, name: Obj) -> Obj {
    run(null_mut(), |interp| {
        Ok(to_c(&interp.get_attr(&arg(o)?, &attr_name(name)?)?))
    })
}

/// `setattr`, or `delattr` for a NULL `value`.
fn set_attr(interp: &mut Interpreter, o: Obj, name: String, value: Obj) -> Result<c_int> {
    let target = arg(o)?;
    if value.is_null() {
        call_builtin(interp, "delattr", &[target, Value::string(name)])?;
    } else {
        interp.assign_attr(target, &name, arg(value)?)?;
    }
    Ok(0)
}

pub(super) extern "C" fn object_set_attr(o: Obj, name: Obj, value: Obj) -> c_int {
    run(-1, |interp| set_attr(interp, o, attr_name(name)?, value))
}

pub(super) extern "C" fn object_set_attr_string(o: Obj, name: *const c_char, value: Obj) -> c_int {
    run(-1, |interp| {
        // SAFETY: C passes a NUL-terminated name.
        let name = unsafe { CStr::from_ptr(name) }
            .to_string_lossy()
            .into_owned();
        set_attr(interp, o, name, value)
    })
}

/// The items of the `args` tuple (NULL: no arguments).
fn args_tuple(op: Obj) -> Result<Vec<Value>> {
    if op.is_null() {
        return Ok(Vec::new());
    }
    match arg(op)?.kind() {
        ValueKind::Tuple(items) => Ok(items.to_vec()),
        _ => Err(PyError::named("TypeError", "argument list must be a tuple")),
    }
}

/// `callable(*args, **kwargs)` with `kwargs` a `dict` or NULL.
fn call_with(
    interp: &mut Interpreter,
    callable: Obj,
    args: Vec<Value>,
    kwargs: Obj,
) -> Result<Obj> {
    let callee = arg(callable)?;
    let mut call: Vec<ExpandedCallArg> = args
        .into_iter()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    if !kwargs.is_null() {
        let pairs = typed(kwargs, Value::is_dict)?
            .dict_with(|d| {
                d.iter()
                    .map(|(k, v)| (key_to_value(k.clone()), v.clone()))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        for (key, value) in pairs {
            let name = key
                .as_str()
                .ok_or_else(|| PyError::named("TypeError", "keywords must be strings"))?;
            call.push(ExpandedCallArg {
                name: Some(name.to_string()),
                value,
            });
        }
    }
    Ok(to_c(&interp.call_function_expanded(callee, &call)?))
}

pub(super) extern "C" fn object_call(callable: Obj, args: Obj, kwargs: Obj) -> Obj {
    run(null_mut(), |interp| {
        call_with(interp, callable, args_tuple(args)?, kwargs)
    })
}

pub(super) extern "C" fn object_call_object(callable: Obj, args: Obj) -> Obj {
    object_call(callable, args, null_mut())
}

pub(super) extern "C" fn object_call_no_args(callable: Obj) -> Obj {
    object_call(callable, null_mut(), null_mut())
}

/// `builtins.<name>(o)` as a new reference.
fn via_builtin(name: &str, o: Obj) -> Obj {
    run(null_mut(), |interp| {
        Ok(to_c(&call_builtin(interp, name, &[arg(o)?])?))
    })
}

pub(super) extern "C" fn object_str(o: Obj) -> Obj {
    via_builtin("str", o)
}

pub(super) extern "C" fn object_repr(o: Obj) -> Obj {
    via_builtin("repr", o)
}

pub(super) extern "C" fn object_get_iter(o: Obj) -> Obj {
    via_builtin("iter", o)
}

pub(super) extern "C" fn object_is_true(o: Obj) -> c_int {
    run(-1, |interp| Ok(truthy(interp, &arg(o)?)? as c_int))
}

pub(super) extern "C" fn object_size(o: Obj) -> isize {
    run(-1, |interp| {
        call_builtin(interp, "len", &[arg(o)?])?
            .as_int()
            .map(|n| n as isize)
            .ok_or_else(|| PyError::named("OverflowError", "length does not fit in Py_ssize_t"))
    })
}

/// `opid` is `Py_LT..=Py_GE` (`0..=5`).
pub(super) extern "C" fn object_rich_compare(a: Obj, b: Obj, opid: c_int) -> Obj {
    run(null_mut(), |interp| {
        let op = usize::try_from(opid)
            .ok()
            .and_then(|i| {
                [
                    BinaryOp::Lt,
                    BinaryOp::Le,
                    BinaryOp::Eq,
                    BinaryOp::Ne,
                    BinaryOp::Gt,
                    BinaryOp::Ge,
                ]
                .get(i)
                .cloned()
            })
            .ok_or_else(bad_internal_call)?;
        Ok(to_c(&interp.eval_binary(arg(a)?, op, arg(b)?)?))
    })
}

/// A hash of `-1` reads as an error to C callers, so it becomes `-2`.
pub(super) extern "C" fn object_hash(o: Obj) -> isize {
    run(-1, |interp| {
        let n = call_builtin(interp, "hash", &[arg(o)?])?
            .as_int()
            .ok_or_else(|| {
                PyError::named("TypeError", "__hash__ method should return an integer")
            })?;
        Ok(if n == -1 { -2 } else { n as isize })
    })
}

pub(super) extern "C" fn object_get_item(o: Obj, key: Obj) -> Obj {
    run(null_mut(), |interp| {
        Ok(to_c(&getitem_value(interp, arg(o)?, arg(key)?)?))
    })
}

/// Does not steal `key` or `value`.
pub(super) extern "C" fn object_set_item(o: Obj, key: Obj, value: Obj) -> c_int {
    run(-1, |interp| {
        setitem_value(interp, arg(o)?, arg(key)?, arg(value)?)?;
        Ok(0)
    })
}

pub(super) extern "C" fn object_del_item(o: Obj, key: Obj) -> c_int {
    run(-1, |interp| {
        delitem_value(interp, arg(o)?, arg(key)?)?;
        Ok(0)
    })
}

/// `builtins.<name>(a, b)` as a C truth value.
fn check(name: &str, a: Obj, b: Obj) -> c_int {
    run(-1, |interp| {
        let result = call_builtin(interp, name, &[arg(a)?, arg(b)?])?;
        Ok(truthy(interp, &result)? as c_int)
    })
}

pub(super) extern "C" fn object_is_instance(inst: Obj, cls: Obj) -> c_int {
    check("isinstance", inst, cls)
}

pub(super) extern "C" fn object_is_subclass(sub: Obj, cls: Obj) -> c_int {
    check("issubclass", sub, cls)
}

/// NULL *without* an exception once the iterator is exhausted.
pub(super) extern "C" fn iter_next(it: Obj) -> Obj {
    run(null_mut(), |interp| {
        Ok(next_item(interp, &arg(it)?)?.map_or(null_mut(), |v| to_c(&v)))
    })
}
