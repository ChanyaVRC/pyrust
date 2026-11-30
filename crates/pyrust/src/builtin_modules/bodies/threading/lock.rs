//! The C-level synchronization types CPython's `threading` imports from
//! `_thread`: `lock` (`threading.Lock` / `_allocate_lock`), `RLock`
//! (`threading._CRLock`, what `threading.RLock()` returns), the
//! `_set_sentinel()` thread state locks behind `Thread.join()`, and the
//! `lock_acquire_parse_args` timeout rules of their `acquire()`.
//!
//! Every blocking acquire waits on a [`NativeLock`] with the GIL released
//! (`NativeLock::acquire`), so other Python threads keep running; the
//! owner / count bookkeeping of `RLock` only changes while the GIL is held.

use std::cell::Cell;
use std::sync::Arc;

use crate::builtin_modules::macros::native_state::{has_native_state, with_native_state};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, NativeLock, current_os_thread_ident};
use crate::value::{Value, ValueKind};

use super::args::{no_args, parse_optional, receiver, varargs_no_kw};
use super::support::{
    address, class, index_of, int_i64, native_instance, runtime_error, truthy, type_error,
    type_name, value_error, with_state,
};

/// `tp_name` of `_thread.lock`.
pub(super) const LOCK_TP: &str = "_thread.lock";
/// `tp_name` of `_thread.RLock`.
pub(super) const RLOCK_TP: &str = "_thread.RLock";

/// `_thread.TIMEOUT_MAX` (`floor(min(PY_TIMEOUT_MAX * 1e-6, _PyTime_MAX))`).
#[cfg(windows)]
pub(super) const TIMEOUT_MAX: f64 = 4_294_967.0;
#[cfg(not(windows))]
pub(super) const TIMEOUT_MAX: f64 = 9_223_372_036.0;

/// `PY_TIMEOUT_MAX` in microseconds.
#[cfg(windows)]
pub(crate) const PY_TIMEOUT_MAX_US: i64 = 0xFFFF_FFFE * 1000;
#[cfg(not(windows))]
pub(crate) const PY_TIMEOUT_MAX_US: i64 = i64::MAX / 1000;

/// The "no timeout" value of `acquire(timeout=-1)`, in nanoseconds.
const UNSET_TIMEOUT_NS: i64 = -1_000_000_000;

/// Native state of a `_thread.lock`.
pub(super) struct LockState(pub(super) Arc<NativeLock>);

/// Native state of a `_thread.RLock` (or subclass) instance.
pub(super) struct RLockState {
    block: Arc<NativeLock>,
    /// `get_ident()` of the owner, 0 when unowned.
    owner: Cell<i64>,
    count: Cell<u64>,
}

impl RLockState {
    fn new() -> Self {
        Self {
            block: NativeLock::new(),
            owner: Cell::new(0),
            count: Cell::new(0),
        }
    }
}

// ---------------------------------------------------------------------------
// Construction and recognition
// ---------------------------------------------------------------------------

/// A new `_thread.lock` object around `lock`.
pub(super) fn lock_value(lock: Arc<NativeLock>) -> Result<Value> {
    native_instance(class(|c| &c.lock)?, LockState(lock))
}

/// `_thread.allocate_lock()`.
pub(super) fn new_lock() -> Result<Value> {
    lock_value(NativeLock::new())
}

/// A new `_thread.RLock` object.
pub(super) fn new_rlock() -> Result<Value> {
    native_instance(class(|c| &c.rlock)?, RLockState::new())
}

/// The native lock of a `_thread.lock` object.
pub(super) fn lock_of(value: &Value) -> Option<Arc<NativeLock>> {
    if !has_native_state::<LockState>(value) {
        return None;
    }
    with_native_state::<LockState, _>(value, LOCK_TP, |s| Ok(Arc::clone(&s.0))).ok()
}

fn expect_lock(value: &Value, method: &str) -> Result<Arc<NativeLock>> {
    lock_of(value).ok_or_else(|| {
        type_error(format!(
            "descriptor '{method}' for 'lock' objects doesn't apply to a '{}' object",
            type_name(value)
        ))
    })
}

fn with_rlock<R>(value: &Value, method: &str, f: impl FnOnce(&RLockState) -> R) -> Result<R> {
    if !has_native_state::<RLockState>(value) {
        return Err(type_error(format!(
            "descriptor '{method}' for '_thread.RLock' objects doesn't apply to a '{}' object",
            type_name(value)
        )));
    }
    with_native_state::<RLockState, _>(value, RLOCK_TP, |s| Ok(f(s)))
}

/// `Py_TYPE(self)->tp_name`: `_thread.RLock` for the exact type, the
/// subclass name otherwise.
fn tp_name(value: &Value, exact: &str) -> String {
    match value.kind() {
        ValueKind::PyInstance(instance) => {
            let class = std::rc::Rc::clone(&instance.borrow().class);
            let class = class.borrow();
            class
                .error_name
                .map_or_else(|| class.name.clone(), str::to_string)
        }
        _ => exact.to_string(),
    }
}

// ---------------------------------------------------------------------------
// `acquire()` argument rules
// ---------------------------------------------------------------------------

/// `pytime_overflow()`: an integer timeout out of the `_PyTime_t` range.
fn time_overflow() -> PyError {
    PyError::named(
        "OverflowError",
        "timestamp too large to convert to C _PyTime_t",
    )
}

/// `pytime_time_t_overflow()`: a float timeout out of the `_PyTime_t` range.
fn time_t_overflow() -> PyError {
    PyError::named(
        "OverflowError",
        "timestamp out of range for platform time_t",
    )
}

/// `_PyTime_FromSecondsObject(obj, _PyTime_ROUND_TIMEOUT)` in nanoseconds.
pub(crate) fn timeout_ns(interp: &mut Interpreter, value: &Value) -> Result<i64> {
    if let Some(seconds) = float_of(value) {
        if seconds.is_nan() {
            return Err(value_error("Invalid value NaN (not a number)"));
        }
        // `_PyTime_ROUND_TIMEOUT` rounds away from zero.
        let ns = seconds * 1e9;
        let ns = if ns >= 0.0 { ns.ceil() } else { ns.floor() };
        if !(ns >= i64::MIN as f64 && ns < -(i64::MIN as f64)) {
            return Err(time_t_overflow());
        }
        return Ok(ns as i64);
    }
    let index = index_of(interp, value)?;
    let seconds = int_i64(&index).ok_or_else(time_overflow)?;
    seconds.checked_mul(1_000_000_000).ok_or_else(time_overflow)
}

/// A `float` (or subclass) payload.
fn float_of(value: &Value) -> Option<f64> {
    match value.kind() {
        ValueKind::Float(f) => Some(f),
        ValueKind::PyInstance(_) => {
            let payload = crate::interpreter::builtin_data_backing(value)?;
            match payload.kind() {
                ValueKind::Float(f) => Some(f),
                _ => None,
            }
        }
        _ => None,
    }
}

/// CPython's `lock_acquire_parse_args`: `(blocking, timeout)` with
/// `timeout` `None` for an unbounded wait and `Some(0.0)` for a
/// non-blocking attempt.
pub(super) fn parse_acquire(
    interp: &mut Interpreter,
    rest: &[ExpandedCallArg],
) -> Result<(bool, Option<f64>)> {
    let slots = parse_optional("acquire", &["blocking", "timeout"], rest)?;
    let blocking = match &slots[0] {
        Some(value) => truthy(interp, value)?,
        None => true,
    };
    let ns = match &slots[1] {
        Some(value) => timeout_ns(interp, value)?,
        None => UNSET_TIMEOUT_NS,
    };
    acquire_mode(blocking, ns)
}

/// The `(blocking, timeout)` of `acquire(blocking, <timeout in ns>)`.
pub(super) fn acquire_mode(blocking: bool, ns: i64) -> Result<(bool, Option<f64>)> {
    if !blocking && ns != UNSET_TIMEOUT_NS {
        return Err(value_error(
            "can't specify a timeout for a non-blocking call",
        ));
    }
    if ns < 0 && ns != UNSET_TIMEOUT_NS {
        return Err(value_error("timeout value must be positive"));
    }
    if !blocking {
        return Ok((false, Some(0.0)));
    }
    if ns == UNSET_TIMEOUT_NS {
        return Ok((true, None));
    }
    // `_PyTime_AsMicroseconds(timeout, _PyTime_ROUND_TIMEOUT)`.
    let micros = ns / 1000 + i64::from(ns % 1000 != 0);
    if micros > PY_TIMEOUT_MAX_US {
        return Err(PyError::named(
            "OverflowError",
            "timeout value is too large",
        ));
    }
    Ok((true, Some(ns as f64 / 1e9)))
}

/// Acquire `lock` as `lock.acquire(blocking, timeout)` does.
pub(super) fn acquire_native(
    interp: &mut Interpreter,
    lock: &NativeLock,
    blocking: bool,
    timeout: Option<f64>,
) -> Result<bool> {
    lock.acquire(interp, blocking, timeout)
}

// ---------------------------------------------------------------------------
// `_thread.lock`
// ---------------------------------------------------------------------------

/// `lock.acquire(blocking=True, timeout=-1)` (also `acquire_lock`,
/// `__enter__`).
pub(super) fn lock_acquire(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args)?;
    let lock = expect_lock(this, "acquire")?;
    let (blocking, timeout) = parse_acquire(interp, rest)?;
    Ok(Value::bool_(acquire_native(
        interp, &lock, blocking, timeout,
    )?))
}

/// `lock.release()` (also `release_lock`).
pub(super) fn lock_release(args: &[ExpandedCallArg], name: &str) -> Result<Value> {
    let (this, rest) = receiver(args)?;
    let lock = expect_lock(this, "release")?;
    no_args(&format!("lock.{name}"), rest)?;
    lock.release()?;
    Ok(Value::none())
}

/// `lock.__exit__(*args)`.
pub(super) fn lock_exit(args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args)?;
    let lock = expect_lock(this, "__exit__")?;
    varargs_no_kw("__exit__", rest)?;
    lock.release()?;
    Ok(Value::none())
}

/// `lock.locked()` (also `locked_lock`).
pub(super) fn lock_locked(args: &[ExpandedCallArg], name: &str) -> Result<Value> {
    let (this, rest) = receiver(args)?;
    let lock = expect_lock(this, "locked")?;
    no_args(&format!("lock.{name}"), rest)?;
    Ok(Value::bool_(lock.is_locked()))
}

/// `lock._at_fork_reinit()` (fork platforms only, as in CPython).
#[cfg(unix)]
pub(super) fn lock_at_fork_reinit(args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args)?;
    let lock = expect_lock(this, "_at_fork_reinit")?;
    no_args("lock._at_fork_reinit", rest)?;
    lock.reset_unlocked();
    Ok(Value::none())
}

/// `repr(lock)`: `<locked _thread.lock object at 0x...>`.
pub(super) fn lock_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, _) = receiver(args)?;
    let lock = expect_lock(this, "__repr__")?;
    let status = if lock.is_locked() {
        "locked"
    } else {
        "unlocked"
    };
    let at = address(interp, this)?;
    Ok(Value::string(format!(
        "<{status} {LOCK_TP} object at {at}>"
    )))
}

/// `_thread.lock(...)`: the type has no constructor.
pub(super) fn lock_new() -> Result<Value> {
    Err(type_error(format!("cannot create '{LOCK_TP}' instances")))
}

// ---------------------------------------------------------------------------
// `_thread.RLock`
// ---------------------------------------------------------------------------

/// `RLock.__new__(cls, *args, **kwargs)` (the arguments are ignored).
pub(super) fn rlock_new(args: &[ExpandedCallArg]) -> Result<Value> {
    let Some((cls, _)) = args.split_first() else {
        return Err(type_error("RLock.__new__(): not enough arguments"));
    };
    let ValueKind::PyClass(cls) = cls.value.kind() else {
        return Err(type_error(format!(
            "RLock.__new__(X): X is not a type object ({})",
            type_name(&cls.value)
        )));
    };
    let base = class(|c| &c.rlock)?;
    if !crate::interpreter::class_is_subclass_of(cls, &base) {
        let name = cls.borrow().name.clone();
        return Err(type_error(format!(
            "RLock.__new__({name}): {name} is not a subtype of _thread.RLock"
        )));
    }
    native_instance(std::rc::Rc::clone(cls), RLockState::new())
}

/// `RLock.acquire(blocking=True, timeout=-1)` (also `__enter__`).
pub(super) fn rlock_acquire(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args)?;
    let (block, owner, count) = with_rlock(this, "acquire", |s| {
        (Arc::clone(&s.block), s.owner.get(), s.count.get())
    })?;
    let (blocking, timeout) = parse_acquire(interp, rest)?;
    let tid = current_os_thread_ident();
    if count > 0 && owner == tid {
        let Some(next) = count.checked_add(1) else {
            return Err(PyError::named(
                "OverflowError",
                "Internal lock count overflowed",
            ));
        };
        with_rlock(this, "acquire", |s| s.count.set(next))?;
        return Ok(Value::bool_(true));
    }
    let acquired = acquire_native(interp, &block, blocking, timeout)?;
    if acquired {
        with_rlock(this, "acquire", |s| {
            s.owner.set(tid);
            s.count.set(1);
        })?;
    }
    Ok(Value::bool_(acquired))
}

/// `RLock.release()` / `RLock.__exit__(*args)`.
pub(super) fn rlock_release(args: &[ExpandedCallArg], name: &str, varargs: bool) -> Result<Value> {
    let (this, rest) = receiver(args)?;
    let tid = current_os_thread_ident();
    let block = with_rlock(this, name, |s| Arc::clone(&s.block))?;
    if varargs {
        varargs_no_kw(name, rest)?;
    } else {
        no_args(&format!("RLock.{name}"), rest)?;
    }
    let release = with_rlock(this, name, |s| {
        if s.count.get() == 0 || s.owner.get() != tid {
            return Err(runtime_error("cannot release un-acquired lock"));
        }
        let count = s.count.get() - 1;
        s.count.set(count);
        if count == 0 {
            s.owner.set(0);
        }
        Ok(count == 0)
    })??;
    if release {
        block.release()?;
    }
    Ok(Value::none())
}

/// `RLock._is_owned()`.
pub(super) fn rlock_is_owned(args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args)?;
    no_args("RLock._is_owned", rest)?;
    let tid = current_os_thread_ident();
    let owned = with_rlock(this, "_is_owned", |s| {
        s.count.get() > 0 && s.owner.get() == tid
    })?;
    Ok(Value::bool_(owned))
}

/// `RLock._recursion_count()`.
pub(super) fn rlock_recursion_count(args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args)?;
    no_args("RLock._recursion_count", rest)?;
    let tid = current_os_thread_ident();
    let count = with_rlock(this, "_recursion_count", |s| {
        if s.owner.get() == tid {
            s.count.get()
        } else {
            0
        }
    })?;
    Ok(Value::int(count as i64))
}

/// `RLock._release_save()` -> `(count, owner)`.
pub(super) fn rlock_release_save(args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args)?;
    no_args("RLock._release_save", rest)?;
    let (block, saved) = with_rlock(this, "_release_save", |s| {
        if s.count.get() == 0 {
            return Err(runtime_error("cannot release un-acquired lock"));
        }
        let saved = (s.count.get(), s.owner.get());
        s.count.set(0);
        s.owner.set(0);
        Ok((Arc::clone(&s.block), saved))
    })??;
    block.release()?;
    Ok(Value::tuple(vec![
        Value::int(saved.0 as i64),
        Value::int(saved.1),
    ]))
}

/// `RLock._acquire_restore((count, owner))`.
pub(super) fn rlock_acquire_restore(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (this, rest) = receiver(args)?;
    let block = with_rlock(this, "_acquire_restore", |s| Arc::clone(&s.block))?;
    let pos = varargs_no_kw("_acquire_restore", rest)?;
    if pos.len() != 1 {
        return Err(type_error(format!(
            "_acquire_restore() takes exactly one argument ({} given)",
            pos.len()
        )));
    }
    let items = match pos[0].kind() {
        ValueKind::Tuple(items) => items.to_vec(),
        ValueKind::List(items) => items.to_vec(),
        _ => {
            return Err(type_error(format!(
                "_acquire_restore() argument 1 must be 2-item sequence, not {}",
                type_name(&pos[0])
            )));
        }
    };
    if items.len() != 2 {
        return Err(type_error(format!(
            "_acquire_restore() argument 1 must be sequence of length 2, not {}",
            items.len()
        )));
    }
    let count = unsigned_long(&items[0])?;
    let owner = unsigned_long(&items[1])?;
    if !block.acquire(interp, false, None)? {
        acquire_native(interp, &block, true, None)?;
    }
    with_rlock(this, "_acquire_restore", |s| {
        s.owner.set(owner);
        s.count.set(count as u64);
    })?;
    Ok(Value::none())
}

/// The `k` format unit (`unsigned long`, masked).
fn unsigned_long(value: &Value) -> Result<i64> {
    int_i64(value).ok_or_else(|| {
        type_error(format!(
            "an integer is required (got type {})",
            type_name(value)
        ))
    })
}

/// `RLock._at_fork_reinit()` (fork platforms only, as in CPython).
#[cfg(unix)]
pub(super) fn rlock_at_fork_reinit(args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = receiver(args)?;
    no_args("RLock._at_fork_reinit", rest)?;
    with_rlock(this, "_at_fork_reinit", |s| {
        s.block.reset_unlocked();
        s.owner.set(0);
        s.count.set(0);
    })?;
    Ok(Value::none())
}

/// `repr(rlock)`: `<unlocked _thread.RLock object owner=0 count=0 at 0x...>`.
pub(super) fn rlock_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, _) = receiver(args)?;
    let (owner, count) = with_rlock(this, "__repr__", |s| (s.owner.get(), s.count.get()))?;
    let status = if count > 0 { "locked" } else { "unlocked" };
    let name = tp_name(this, RLOCK_TP);
    let at = address(interp, this)?;
    Ok(Value::string(format!(
        "<{status} {name} object owner={owner} count={count} at {at}>"
    )))
}

// ---------------------------------------------------------------------------
// Thread state sentinels
// ---------------------------------------------------------------------------

/// `_thread._set_sentinel()`: a new lock that is released when the calling
/// thread's Python state goes away (`Thread._tstate_lock`).
pub(super) fn set_sentinel(args: &[ExpandedCallArg]) -> Result<Value> {
    no_args("_thread._set_sentinel", args)?;
    let lock = NativeLock::new();
    let ident = current_os_thread_ident();
    with_state(|s| {
        s.sentinels
            .entry(ident)
            .or_default()
            .push(Arc::clone(&lock))
    })?;
    lock_value(lock)
}

/// Tear down the Python state of the finishing thread `ident`: drop its
/// `local` dictionaries and release its `_set_sentinel()` locks (which wakes
/// `Thread.join()`), as CPython does when a thread state is deleted.
pub(super) fn finish_thread_state(ident: i64) {
    let Ok((sentinels, locals)) = with_state(|s| {
        let sentinels = s.sentinels.remove(&ident).unwrap_or_default();
        s.locals.retain(|weak| weak.strong_count() > 0);
        let locals: Vec<_> = s.locals.iter().filter_map(std::rc::Weak::upgrade).collect();
        (sentinels, locals)
    }) else {
        return;
    };
    for dicts in locals {
        let removed = dicts.borrow_mut().remove(&ident);
        drop(removed);
    }
    for lock in sentinels {
        if lock.is_locked() {
            let _ = lock.release();
        }
    }
}
