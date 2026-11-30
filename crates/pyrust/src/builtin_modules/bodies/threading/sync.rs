//! The pure-Python synchronization classes of `Lib/threading.py`: `_RLock`
//! (`_PyRLock`), `Condition`, `Semaphore`, `BoundedSemaphore`, `Event` and
//! `Barrier`.
//!
//! As in the source, their state lives in the instance `__dict__` under the
//! source's names (`_lock`, `_waiters`, `_value`, `_flag`, `_state`, ...),
//! the methods call each other through the instance and the module globals
//! (`RLock`, `Lock`, `Condition`, `_time`, `BrokenBarrierError`, ...) are
//! read at call time, so subclasses and patched attributes behave as in
//! CPython.  Every wait ends in a `_thread.lock` acquire, which blocks with
//! the GIL released.

use crate::ast::BinaryOp;
use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter, current_os_thread_ident};
use crate::value::Value;

use super::args::{Sig, bind, sig, sig_star};
use super::lock::{acquire_mode, acquire_native, lock_of, new_lock, timeout_ns};
use super::support::{
    Caught, address, attr, attr_truthy, binary, call, call_owned, check_assert, class_path,
    compare, deprecated, getattr_opt, getitem, global, method, now, percent, py_len, raise_global,
    runtime_error, set_attr, truthy, try_catch, type_error, value_error, with_cm,
};

fn int(n: i64) -> Value {
    Value::int(n)
}

/// `try: body except <builtin name>: pass`.
fn ignore<T>(
    interp: &mut Interpreter,
    name: &str,
    body: impl FnOnce(&mut Interpreter) -> Result<T>,
) -> Result<Option<T>> {
    match try_catch(interp, body)? {
        Ok(value) => Ok(Some(value)),
        Err(caught) if caught.is(name) => {
            caught.leave();
            Ok(None)
        }
        Err(caught) => Err(caught.reraise()),
    }
}

// ---------------------------------------------------------------------------
// _RLock
// ---------------------------------------------------------------------------

const PYRLOCK_INIT: Sig = sig("_RLock.__init__", &["self"], 0);
const PYRLOCK_REPR: Sig = sig("_RLock.__repr__", &["self"], 0);
const PYRLOCK_AT_FORK: Sig = sig("_RLock._at_fork_reinit", &["self"], 0);
const PYRLOCK_ACQUIRE: Sig = sig("_RLock.acquire", &["self", "blocking", "timeout"], 2);
const PYRLOCK_RELEASE: Sig = sig("_RLock.release", &["self"], 0);
const PYRLOCK_EXIT: Sig = sig("_RLock.__exit__", &["self", "t", "v", "tb"], 0);
const PYRLOCK_ACQUIRE_RESTORE: Sig = sig("_RLock._acquire_restore", &["self", "state"], 0);
const PYRLOCK_RELEASE_SAVE: Sig = sig("_RLock._release_save", &["self"], 0);
const PYRLOCK_IS_OWNED: Sig = sig("_RLock._is_owned", &["self"], 0);
const PYRLOCK_RECURSION_COUNT: Sig = sig("_RLock._recursion_count", &["self"], 0);

fn get_ident() -> Value {
    Value::int(current_os_thread_ident())
}

pub(super) fn pyrlock_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&PYRLOCK_INIT, args)?.req(0);
    let allocate = global("_allocate_lock")?;
    let block = call(interp, allocate, &[])?;
    set_attr(interp, &this, "_block", block)?;
    set_attr(interp, &this, "_owner", Value::none())?;
    set_attr(interp, &this, "_count", int(0))?;
    Ok(Value::none())
}

pub(super) fn pyrlock_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&PYRLOCK_REPR, args)?.req(0);
    let mut owner = attr(interp, &this, "_owner")?;
    let active = global("_active")?;
    let key = owner.clone();
    if let Some(thread) = ignore(interp, "KeyError", |interp| getitem(interp, &active, key))? {
        owner = attr(interp, &thread, "name")?;
    }
    let block = attr(interp, &this, "_block")?;
    let locked = method(interp, &block, "locked", &[])?;
    let status = if truthy(interp, &locked)? {
        "locked"
    } else {
        "unlocked"
    };
    let cls = attr(interp, &this, "__class__")?;
    let module = attr(interp, &cls, "__module__")?;
    let qualname = attr(interp, &cls, "__qualname__")?;
    let count = attr(interp, &this, "_count")?;
    let at = address(interp, &this)?;
    let text = percent(
        interp,
        "<%s %s.%s object owner=%r count=%d at %s>",
        vec![
            Value::string(status),
            module,
            qualname,
            owner,
            count,
            Value::string(at),
        ],
    )?;
    Ok(Value::string(text))
}

pub(super) fn pyrlock_at_fork_reinit(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = bind(&PYRLOCK_AT_FORK, args)?.req(0);
    let block = attr(interp, &this, "_block")?;
    method(interp, &block, "_at_fork_reinit", &[])?;
    set_attr(interp, &this, "_owner", Value::none())?;
    set_attr(interp, &this, "_count", int(0))?;
    Ok(Value::none())
}

pub(super) fn pyrlock_acquire(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&PYRLOCK_ACQUIRE, args)?;
    let this = b.req(0);
    let blocking = b.or(1, || Value::bool_(true));
    let timeout = b.or(2, || int(-1));
    let me = get_ident();
    let owner = attr(interp, &this, "_owner")?;
    if compare(interp, &owner, BinaryOp::Eq, &me)? {
        let count = attr(interp, &this, "_count")?;
        let count = binary(interp, &count, BinaryOp::Add, &int(1))?;
        set_attr(interp, &this, "_count", count)?;
        return Ok(int(1));
    }
    let block = attr(interp, &this, "_block")?;
    let rc = method(interp, &block, "acquire", &[blocking, timeout])?;
    if truthy(interp, &rc)? {
        set_attr(interp, &this, "_owner", me)?;
        set_attr(interp, &this, "_count", int(1))?;
    }
    Ok(rc)
}

pub(super) fn pyrlock_release(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&PYRLOCK_RELEASE, args)?.req(0);
    pyrlock_release_impl(interp, &this)
}

fn pyrlock_release_impl(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let owner = attr(interp, this, "_owner")?;
    if compare(interp, &owner, BinaryOp::Ne, &get_ident())? {
        return Err(runtime_error("cannot release un-acquired lock"));
    }
    let count = attr(interp, this, "_count")?;
    let count = binary(interp, &count, BinaryOp::Sub, &int(1))?;
    set_attr(interp, this, "_count", count.clone())?;
    if !truthy(interp, &count)? {
        set_attr(interp, this, "_owner", Value::none())?;
        let block = attr(interp, this, "_block")?;
        method(interp, &block, "release", &[])?;
    }
    Ok(Value::none())
}

pub(super) fn pyrlock_exit(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&PYRLOCK_EXIT, args)?.req(0);
    method(interp, &this, "release", &[])?;
    Ok(Value::none())
}

pub(super) fn pyrlock_acquire_restore(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&PYRLOCK_ACQUIRE_RESTORE, args)?;
    let this = b.req(0);
    let state = b.req(1);
    let block = attr(interp, &this, "_block")?;
    method(interp, &block, "acquire", &[])?;
    let [count, owner] = unpack2(interp, &state)?;
    set_attr(interp, &this, "_count", count)?;
    set_attr(interp, &this, "_owner", owner)?;
    Ok(Value::none())
}

/// `a, b = value`.
fn unpack2(interp: &mut Interpreter, value: &Value) -> Result<[Value; 2]> {
    let iterable =
        match crate::builtin_modules::bz2::support::try_except(interp, "TypeError", |interp| {
            let iter = super::support::builtin(interp, "iter")?;
            call(interp, iter, std::slice::from_ref(value))
        })? {
            Ok(iterator) => iterator,
            Err(_) => {
                return Err(type_error(format!(
                    "cannot unpack non-iterable {} object",
                    super::support::type_name(value)
                )));
            }
        };
    let items = interp.collect_iterable(&iterable)?;
    match <[Value; 2]>::try_from(items) {
        Ok(pair) => Ok(pair),
        Err(items) if items.len() < 2 => Err(value_error(format!(
            "not enough values to unpack (expected 2, got {})",
            items.len()
        ))),
        Err(_) => Err(value_error("too many values to unpack (expected 2)")),
    }
}

pub(super) fn pyrlock_release_save(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = bind(&PYRLOCK_RELEASE_SAVE, args)?.req(0);
    let count = attr(interp, &this, "_count")?;
    if compare(interp, &count, BinaryOp::Eq, &int(0))? {
        return Err(runtime_error("cannot release un-acquired lock"));
    }
    set_attr(interp, &this, "_count", int(0))?;
    let owner = attr(interp, &this, "_owner")?;
    set_attr(interp, &this, "_owner", Value::none())?;
    let block = attr(interp, &this, "_block")?;
    method(interp, &block, "release", &[])?;
    Ok(Value::tuple(vec![count, owner]))
}

pub(super) fn pyrlock_is_owned(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = bind(&PYRLOCK_IS_OWNED, args)?.req(0);
    let owner = attr(interp, &this, "_owner")?;
    binary(interp, &owner, BinaryOp::Eq, &get_ident())
}

pub(super) fn pyrlock_recursion_count(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = bind(&PYRLOCK_RECURSION_COUNT, args)?.req(0);
    let owner = attr(interp, &this, "_owner")?;
    if compare(interp, &owner, BinaryOp::Ne, &get_ident())? {
        return Ok(int(0));
    }
    attr(interp, &this, "_count")
}

// ---------------------------------------------------------------------------
// Condition
// ---------------------------------------------------------------------------

const COND_INIT: Sig = sig("Condition.__init__", &["self", "lock"], 1);
const COND_AT_FORK: Sig = sig("Condition._at_fork_reinit", &["self"], 0);
const COND_ENTER: Sig = sig("Condition.__enter__", &["self"], 0);
const COND_EXIT: Sig = sig_star("Condition.__exit__", &["self"], 0);
const COND_REPR: Sig = sig("Condition.__repr__", &["self"], 0);
const COND_RELEASE_SAVE: Sig = sig("Condition._release_save", &["self"], 0);
const COND_ACQUIRE_RESTORE: Sig = sig("Condition._acquire_restore", &["self", "x"], 0);
const COND_IS_OWNED: Sig = sig("Condition._is_owned", &["self"], 0);
const COND_WAIT: Sig = sig("Condition.wait", &["self", "timeout"], 1);
const COND_WAIT_FOR: Sig = sig("Condition.wait_for", &["self", "predicate", "timeout"], 1);
const COND_NOTIFY: Sig = sig("Condition.notify", &["self", "n"], 1);
const COND_NOTIFY_ALL: Sig = sig("Condition.notify_all", &["self"], 0);
const COND_NOTIFYALL: Sig = sig("Condition.notifyAll", &["self"], 0);

pub(super) fn cond_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&COND_INIT, args)?;
    let this = b.req(0);
    let mut lock = b.or_none(1);
    if lock.is_none() {
        let rlock = global("RLock")?;
        lock = call(interp, rlock, &[])?;
    }
    set_attr(interp, &this, "_lock", lock.clone())?;
    // Export the lock's acquire() and release() methods
    let acquire = attr(interp, &lock, "acquire")?;
    set_attr(interp, &this, "acquire", acquire)?;
    let release = attr(interp, &lock, "release")?;
    set_attr(interp, &this, "release", release)?;
    // If the lock defines _release_save() and/or _acquire_restore(),
    // these override the default implementations (which just call
    // release() and acquire() on the lock).  Ditto for _is_owned().
    for name in ["_release_save", "_acquire_restore", "_is_owned"] {
        if let Some(bound) = getattr_opt(interp, &lock, name)? {
            set_attr(interp, &this, name, bound)?;
        }
    }
    let deque = global("_deque")?;
    let waiters = call(interp, deque, &[])?;
    set_attr(interp, &this, "_waiters", waiters)?;
    Ok(Value::none())
}

pub(super) fn cond_at_fork_reinit(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = bind(&COND_AT_FORK, args)?.req(0);
    let lock = attr(interp, &this, "_lock")?;
    method(interp, &lock, "_at_fork_reinit", &[])?;
    let waiters = attr(interp, &this, "_waiters")?;
    method(interp, &waiters, "clear", &[])?;
    Ok(Value::none())
}

pub(super) fn cond_enter(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&COND_ENTER, args)?.req(0);
    let lock = attr(interp, &this, "_lock")?;
    method(interp, &lock, "__enter__", &[])
}

pub(super) fn cond_exit(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&COND_EXIT, args)?;
    let this = b.req(0);
    let lock = attr(interp, &this, "_lock")?;
    let exit = attr(interp, &lock, "__exit__")?;
    call_owned(interp, exit, std::mem::take(&mut b.var_pos), Vec::new())
}

pub(super) fn cond_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&COND_REPR, args)?.req(0);
    let lock = attr(interp, &this, "_lock")?;
    let waiters = attr(interp, &this, "_waiters")?;
    let n = py_len(interp, &waiters)?;
    Ok(Value::string(percent(
        interp,
        "<Condition(%s, %d)>",
        vec![lock, n],
    )?))
}

pub(super) fn cond_release_save(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = bind(&COND_RELEASE_SAVE, args)?.req(0);
    let lock = attr(interp, &this, "_lock")?;
    method(interp, &lock, "release", &[])?; // No state to save
    Ok(Value::none())
}

pub(super) fn cond_acquire_restore(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = bind(&COND_ACQUIRE_RESTORE, args)?.req(0);
    let lock = attr(interp, &this, "_lock")?;
    method(interp, &lock, "acquire", &[])?; // Ignore saved state
    Ok(Value::none())
}

pub(super) fn cond_is_owned(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&COND_IS_OWNED, args)?.req(0);
    // Return True if lock is owned by current_thread.
    // This method is called only if _lock doesn't have _is_owned().
    let lock = attr(interp, &this, "_lock")?;
    let got = method(interp, &lock, "acquire", &[Value::bool_(false)])?;
    if truthy(interp, &got)? {
        method(interp, &lock, "release", &[])?;
        Ok(Value::bool_(false))
    } else {
        Ok(Value::bool_(true))
    }
}

pub(super) fn cond_wait(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&COND_WAIT, args)?;
    let this = b.req(0);
    let timeout = b.or_none(1);
    condition_wait(interp, &this, &timeout).map(Value::bool_)
}

/// `Condition.wait(timeout)` on `this`.
fn condition_wait(interp: &mut Interpreter, this: &Value, timeout: &Value) -> Result<bool> {
    let owned = method(interp, this, "_is_owned", &[])?;
    if !truthy(interp, &owned)? {
        return Err(runtime_error("cannot wait on un-acquired lock"));
    }
    let waiter = new_lock()?;
    let Some(wlock) = lock_of(&waiter) else {
        return Err(runtime_error("threading: waiter lock is not a lock"));
    };
    acquire_native(interp, &wlock, true, None)?;
    let waiters = attr(interp, this, "_waiters")?;
    method(interp, &waiters, "append", std::slice::from_ref(&waiter))?;
    let saved_state = method(interp, this, "_release_save", &[])?;
    let mut gotit = false;
    // try:    # restore state no matter what (e.g., KeyboardInterrupt)
    let outcome: Result<()> = (|| {
        if timeout.is_none() {
            acquire_native(interp, &wlock, true, None)?;
            gotit = true;
        } else if compare(interp, timeout, BinaryOp::Gt, &int(0))? {
            let ns = timeout_ns(interp, timeout)?;
            let (blocking, secs) = acquire_mode(true, ns)?;
            gotit = acquire_native(interp, &wlock, blocking, secs)?;
        } else {
            gotit = acquire_native(interp, &wlock, false, Some(0.0))?;
        }
        Ok(())
    })();
    // finally:
    method(interp, this, "_acquire_restore", &[saved_state])?;
    if !gotit {
        let waiters = attr(interp, this, "_waiters")?;
        ignore(interp, "ValueError", |interp| {
            method(interp, &waiters, "remove", std::slice::from_ref(&waiter))
        })?;
    }
    outcome.map(|()| gotit)
}

pub(super) fn cond_wait_for(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&COND_WAIT_FOR, args)?;
    let this = b.req(0);
    let predicate = b.req(1);
    let timeout = b.or_none(2);
    let mut endtime = Value::none();
    let mut waittime = timeout;
    let mut result = call(interp, predicate.clone(), &[])?;
    while !truthy(interp, &result)? {
        if !waittime.is_none() {
            if endtime.is_none() {
                let start = now(interp)?;
                endtime = binary(interp, &start, BinaryOp::Add, &waittime)?;
            } else {
                let current = now(interp)?;
                waittime = binary(interp, &endtime, BinaryOp::Sub, &current)?;
                if compare(interp, &waittime, BinaryOp::Le, &int(0))? {
                    break;
                }
            }
        }
        method(interp, &this, "wait", std::slice::from_ref(&waittime))?;
        result = call(interp, predicate.clone(), &[])?;
    }
    Ok(result)
}

pub(super) fn cond_notify(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&COND_NOTIFY, args)?;
    let this = b.req(0);
    let n = b.or(1, || int(1));
    condition_notify(interp, &this, n)?;
    Ok(Value::none())
}

/// `Condition.notify(n)` on `this`.
fn condition_notify(interp: &mut Interpreter, this: &Value, mut n: Value) -> Result<()> {
    let owned = method(interp, this, "_is_owned", &[])?;
    if !truthy(interp, &owned)? {
        return Err(runtime_error("cannot notify on un-acquired lock"));
    }
    let waiters = attr(interp, this, "_waiters")?;
    while truthy(interp, &waiters)? && compare(interp, &n, BinaryOp::Gt, &int(0))? {
        let waiter = getitem(interp, &waiters, int(0))?;
        let released = match lock_of(&waiter) {
            Some(lock) => lock.release().is_ok(),
            None => ignore(interp, "RuntimeError", |interp| {
                method(interp, &waiter, "release", &[])
            })?
            .is_some(),
        };
        // gh-92530: The previous call of notify() released the lock, but
        // was interrupted before removing it from the queue.
        if released {
            n = binary(interp, &n, BinaryOp::Sub, &int(1))?;
        }
        ignore(interp, "ValueError", |interp| {
            method(interp, &waiters, "remove", std::slice::from_ref(&waiter))
        })?;
    }
    Ok(())
}

pub(super) fn cond_notify_all(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&COND_NOTIFY_ALL, args)?.req(0);
    let waiters = attr(interp, &this, "_waiters")?;
    let n = py_len(interp, &waiters)?;
    method(interp, &this, "notify", &[n])?;
    Ok(Value::none())
}

pub(super) fn cond_notify_all_deprecated(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = bind(&COND_NOTIFYALL, args)?.req(0);
    deprecated(
        interp,
        "notifyAll() is deprecated, use notify_all() instead",
    )?;
    method(interp, &this, "notify_all", &[])?;
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// Semaphore / BoundedSemaphore
// ---------------------------------------------------------------------------

const SEM_INIT: Sig = sig("Semaphore.__init__", &["self", "value"], 1);
const SEM_REPR: Sig = sig("Semaphore.__repr__", &["self"], 0);
const SEM_ACQUIRE: Sig = sig("Semaphore.acquire", &["self", "blocking", "timeout"], 2);
const SEM_RELEASE: Sig = sig("Semaphore.release", &["self", "n"], 1);
const SEM_EXIT: Sig = sig("Semaphore.__exit__", &["self", "t", "v", "tb"], 0);
const BSEM_INIT: Sig = sig("BoundedSemaphore.__init__", &["self", "value"], 1);
const BSEM_REPR: Sig = sig("BoundedSemaphore.__repr__", &["self"], 0);
const BSEM_RELEASE: Sig = sig("BoundedSemaphore.release", &["self", "n"], 1);

/// `Condition(Lock())` through the module globals.
fn new_condition_with_lock(interp: &mut Interpreter) -> Result<Value> {
    let lock_factory = global("Lock")?;
    let lock = call(interp, lock_factory, &[])?;
    let condition = global("Condition")?;
    call(interp, condition, &[lock])
}

pub(super) fn sem_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SEM_INIT, args)?;
    let this = b.req(0);
    let value = b.or(1, || int(1));
    semaphore_init(interp, &this, value)?;
    Ok(Value::none())
}

fn semaphore_init(interp: &mut Interpreter, this: &Value, value: Value) -> Result<()> {
    if compare(interp, &value, BinaryOp::Lt, &int(0))? {
        return Err(value_error("semaphore initial value must be >= 0"));
    }
    let cond = new_condition_with_lock(interp)?;
    set_attr(interp, this, "_cond", cond)?;
    set_attr(interp, this, "_value", value)?;
    Ok(())
}

pub(super) fn sem_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&SEM_REPR, args)?.req(0);
    let path = class_path(interp, &this)?;
    let at = address(interp, &this)?;
    let value = attr(interp, &this, "_value")?;
    let value = super::support::format_text(interp, &value)?;
    Ok(Value::string(format!("<{path} at {at}: value={value}>")))
}

pub(super) fn sem_acquire(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SEM_ACQUIRE, args)?;
    let this = b.req(0);
    let blocking = b.or(1, || Value::bool_(true));
    let mut timeout = b.or_none(2);
    let blocking = truthy(interp, &blocking)?;
    if !blocking && !timeout.is_none() {
        return Err(value_error(
            "can't specify timeout for non-blocking acquire",
        ));
    }
    let mut rc = false;
    let mut endtime = Value::none();
    let cond = attr(interp, &this, "_cond")?;
    with_cm(interp, &cond, |interp| {
        loop {
            let value = attr(interp, &this, "_value")?;
            if !compare(interp, &value, BinaryOp::Eq, &int(0))? {
                let value = binary(interp, &value, BinaryOp::Sub, &int(1))?;
                set_attr(interp, &this, "_value", value)?;
                rc = true;
                break;
            }
            if !blocking {
                break;
            }
            if !timeout.is_none() {
                if endtime.is_none() {
                    let start = now(interp)?;
                    endtime = binary(interp, &start, BinaryOp::Add, &timeout)?;
                } else {
                    let current = now(interp)?;
                    timeout = binary(interp, &endtime, BinaryOp::Sub, &current)?;
                    if compare(interp, &timeout, BinaryOp::Le, &int(0))? {
                        break;
                    }
                }
            }
            let cond = attr(interp, &this, "_cond")?;
            method(interp, &cond, "wait", std::slice::from_ref(&timeout))?;
        }
        Ok(())
    })?;
    Ok(Value::bool_(rc))
}

pub(super) fn sem_release(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SEM_RELEASE, args)?;
    let this = b.req(0);
    let n = b.or(1, || int(1));
    if compare(interp, &n, BinaryOp::Lt, &int(1))? {
        return Err(value_error("n must be one or more"));
    }
    let cond = attr(interp, &this, "_cond")?;
    with_cm(interp, &cond, |interp| {
        let value = attr(interp, &this, "_value")?;
        let value = binary(interp, &value, BinaryOp::Add, &n)?;
        set_attr(interp, &this, "_value", value)?;
        let cond = attr(interp, &this, "_cond")?;
        method(interp, &cond, "notify", std::slice::from_ref(&n))?;
        Ok(())
    })?;
    Ok(Value::none())
}

pub(super) fn sem_exit(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&SEM_EXIT, args)?.req(0);
    method(interp, &this, "release", &[])?;
    Ok(Value::none())
}

pub(super) fn bsem_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&BSEM_INIT, args)?;
    let this = b.req(0);
    let value = b.or(1, || int(1));
    // super().__init__(value)
    let cls = global("BoundedSemaphore")?;
    let super_type = super::support::builtin(interp, "super")?;
    let parent = call(interp, super_type, &[cls, this.clone()])?;
    method(interp, &parent, "__init__", std::slice::from_ref(&value))?;
    set_attr(interp, &this, "_initial_value", value)?;
    Ok(Value::none())
}

pub(super) fn bsem_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&BSEM_REPR, args)?.req(0);
    let path = class_path(interp, &this)?;
    let at = address(interp, &this)?;
    let value = attr(interp, &this, "_value")?;
    let value = super::support::format_text(interp, &value)?;
    let initial = attr(interp, &this, "_initial_value")?;
    let initial = super::support::format_text(interp, &initial)?;
    Ok(Value::string(format!(
        "<{path} at {at}: value={value}/{initial}>"
    )))
}

pub(super) fn bsem_release(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&BSEM_RELEASE, args)?;
    let this = b.req(0);
    let n = b.or(1, || int(1));
    if compare(interp, &n, BinaryOp::Lt, &int(1))? {
        return Err(value_error("n must be one or more"));
    }
    let cond = attr(interp, &this, "_cond")?;
    with_cm(interp, &cond, |interp| {
        let value = attr(interp, &this, "_value")?;
        let raised = binary(interp, &value, BinaryOp::Add, &n)?;
        let initial = attr(interp, &this, "_initial_value")?;
        if compare(interp, &raised, BinaryOp::Gt, &initial)? {
            return Err(value_error("Semaphore released too many times"));
        }
        let value = attr(interp, &this, "_value")?;
        let value = binary(interp, &value, BinaryOp::Add, &n)?;
        set_attr(interp, &this, "_value", value)?;
        let cond = attr(interp, &this, "_cond")?;
        method(interp, &cond, "notify", std::slice::from_ref(&n))?;
        Ok(())
    })?;
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// Event
// ---------------------------------------------------------------------------

const EVENT_INIT: Sig = sig("Event.__init__", &["self"], 0);
const EVENT_REPR: Sig = sig("Event.__repr__", &["self"], 0);
const EVENT_AT_FORK: Sig = sig("Event._at_fork_reinit", &["self"], 0);
const EVENT_IS_SET: Sig = sig("Event.is_set", &["self"], 0);
const EVENT_ISSET: Sig = sig("Event.isSet", &["self"], 0);
const EVENT_SET: Sig = sig("Event.set", &["self"], 0);
const EVENT_CLEAR: Sig = sig("Event.clear", &["self"], 0);
const EVENT_WAIT: Sig = sig("Event.wait", &["self", "timeout"], 1);

pub(super) fn event_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&EVENT_INIT, args)?.req(0);
    let cond = new_condition_with_lock(interp)?;
    set_attr(interp, &this, "_cond", cond)?;
    set_attr(interp, &this, "_flag", Value::bool_(false))?;
    Ok(Value::none())
}

pub(super) fn event_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&EVENT_REPR, args)?.req(0);
    let path = class_path(interp, &this)?;
    let status = if attr_truthy(interp, &this, "_flag")? {
        "set"
    } else {
        "unset"
    };
    let at = address(interp, &this)?;
    Ok(Value::string(format!("<{path} at {at}: {status}>")))
}

pub(super) fn event_at_fork_reinit(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = bind(&EVENT_AT_FORK, args)?.req(0);
    let cond = attr(interp, &this, "_cond")?;
    method(interp, &cond, "_at_fork_reinit", &[])?;
    Ok(Value::none())
}

pub(super) fn event_is_set(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&EVENT_IS_SET, args)?.req(0);
    attr(interp, &this, "_flag")
}

pub(super) fn event_is_set_deprecated(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = bind(&EVENT_ISSET, args)?.req(0);
    deprecated(interp, "isSet() is deprecated, use is_set() instead")?;
    method(interp, &this, "is_set", &[])
}

pub(super) fn event_set(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&EVENT_SET, args)?.req(0);
    let cond = attr(interp, &this, "_cond")?;
    with_cm(interp, &cond, |interp| {
        set_attr(interp, &this, "_flag", Value::bool_(true))?;
        let cond = attr(interp, &this, "_cond")?;
        method(interp, &cond, "notify_all", &[])?;
        Ok(())
    })?;
    Ok(Value::none())
}

pub(super) fn event_clear(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&EVENT_CLEAR, args)?.req(0);
    let cond = attr(interp, &this, "_cond")?;
    with_cm(interp, &cond, |interp| {
        set_attr(interp, &this, "_flag", Value::bool_(false))
    })?;
    Ok(Value::none())
}

pub(super) fn event_wait(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&EVENT_WAIT, args)?;
    let this = b.req(0);
    let timeout = b.or_none(1);
    let cond = attr(interp, &this, "_cond")?;
    let signaled = with_cm(interp, &cond, |interp| {
        let mut signaled = attr(interp, &this, "_flag")?;
        if !truthy(interp, &signaled)? {
            let cond = attr(interp, &this, "_cond")?;
            signaled = method(interp, &cond, "wait", std::slice::from_ref(&timeout))?;
        }
        Ok(signaled)
    })?;
    Ok(signaled.unwrap_or_else(Value::none))
}

// ---------------------------------------------------------------------------
// Barrier
// ---------------------------------------------------------------------------

const BARRIER_INIT: Sig = sig(
    "Barrier.__init__",
    &["self", "parties", "action", "timeout"],
    2,
);
const BARRIER_REPR: Sig = sig("Barrier.__repr__", &["self"], 0);
const BARRIER_WAIT: Sig = sig("Barrier.wait", &["self", "timeout"], 1);
const BARRIER_ENTER: Sig = sig("Barrier._enter", &["self"], 0);
const BARRIER_RELEASE: Sig = sig("Barrier._release", &["self"], 0);
const BARRIER_WAIT_INNER: Sig = sig("Barrier._wait", &["self", "timeout"], 0);
const BARRIER_EXIT: Sig = sig("Barrier._exit", &["self"], 0);
const BARRIER_RESET: Sig = sig("Barrier.reset", &["self"], 0);
const BARRIER_ABORT: Sig = sig("Barrier.abort", &["self"], 0);
const BARRIER_BREAK: Sig = sig("Barrier._break", &["self"], 0);
const BARRIER_PARTIES: Sig = sig("Barrier.parties", &["self"], 0);
const BARRIER_N_WAITING: Sig = sig("Barrier.n_waiting", &["self"], 0);
const BARRIER_BROKEN: Sig = sig("Barrier.broken", &["self"], 0);

/// `self._state` compared with a small integer.
fn state_is(interp: &mut Interpreter, this: &Value, op: BinaryOp, n: i64) -> Result<bool> {
    let state = attr(interp, this, "_state")?;
    compare(interp, &state, op, &int(n))
}

/// `self._state in (-1, 1)`.
fn draining_or_resetting(interp: &mut Interpreter, this: &Value) -> Result<bool> {
    Ok(state_is(interp, this, BinaryOp::Eq, -1)? || state_is(interp, this, BinaryOp::Eq, 1)?)
}

pub(super) fn barrier_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&BARRIER_INIT, args)?;
    let this = b.req(0);
    let parties = b.req(1);
    let action = b.or_none(2);
    let timeout = b.or_none(3);
    let cond = new_condition_with_lock(interp)?;
    set_attr(interp, &this, "_cond", cond)?;
    set_attr(interp, &this, "_action", action)?;
    set_attr(interp, &this, "_timeout", timeout)?;
    set_attr(interp, &this, "_parties", parties)?;
    set_attr(interp, &this, "_state", int(0))?; // 0 filling, 1 draining, -1 resetting, -2 broken
    set_attr(interp, &this, "_count", int(0))?;
    Ok(Value::none())
}

pub(super) fn barrier_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&BARRIER_REPR, args)?.req(0);
    let path = class_path(interp, &this)?;
    let at = address(interp, &this)?;
    if attr_truthy(interp, &this, "broken")? {
        return Ok(Value::string(format!("<{path} at {at}: broken>")));
    }
    let n_waiting = attr(interp, &this, "n_waiting")?;
    let n_waiting = super::support::format_text(interp, &n_waiting)?;
    let parties = attr(interp, &this, "parties")?;
    let parties = super::support::format_text(interp, &parties)?;
    Ok(Value::string(format!(
        "<{path} at {at}: waiters={n_waiting}/{parties}>"
    )))
}

pub(super) fn barrier_wait(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&BARRIER_WAIT, args)?;
    let this = b.req(0);
    let mut timeout = b.or_none(1);
    if timeout.is_none() {
        timeout = attr(interp, &this, "_timeout")?;
    }
    let cond = attr(interp, &this, "_cond")?;
    let index = with_cm(interp, &cond, |interp| {
        method(interp, &this, "_enter", &[])?; // Block while the barrier drains.
        let index = attr(interp, &this, "_count")?;
        let count = binary(interp, &index, BinaryOp::Add, &int(1))?;
        set_attr(interp, &this, "_count", count)?;
        // try:
        let outcome = (|| {
            let next = binary(interp, &index, BinaryOp::Add, &int(1))?;
            let parties = attr(interp, &this, "_parties")?;
            if compare(interp, &next, BinaryOp::Eq, &parties)? {
                // We release the barrier
                method(interp, &this, "_release", &[])?;
            } else {
                // We wait until someone releases us
                method(interp, &this, "_wait", std::slice::from_ref(&timeout))?;
            }
            Ok(index.clone())
        })();
        // finally:
        let count = attr(interp, &this, "_count")?;
        let count = binary(interp, &count, BinaryOp::Sub, &int(1))?;
        set_attr(interp, &this, "_count", count)?;
        // Wake up any threads waiting for barrier to drain.
        method(interp, &this, "_exit", &[])?;
        outcome
    })?;
    Ok(index.unwrap_or_else(Value::none))
}

pub(super) fn barrier_enter(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&BARRIER_ENTER, args)?.req(0);
    while draining_or_resetting(interp, &this)? {
        // It is draining or resetting, wait until done
        let cond = attr(interp, &this, "_cond")?;
        method(interp, &cond, "wait", &[])?;
    }
    // see if the barrier is in a broken state
    if state_is(interp, &this, BinaryOp::Lt, 0)? {
        return Err(raise_global(interp, "BrokenBarrierError"));
    }
    check_assert(state_is(interp, &this, BinaryOp::Eq, 0)?, None)?;
    Ok(Value::none())
}

pub(super) fn barrier_release(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&BARRIER_RELEASE, args)?.req(0);
    let body = try_catch(interp, |interp| {
        let action = attr(interp, &this, "_action")?;
        if truthy(interp, &action)? {
            call(interp, action, &[])?;
        }
        // enter draining state
        set_attr(interp, &this, "_state", int(1))?;
        let cond = attr(interp, &this, "_cond")?;
        method(interp, &cond, "notify_all", &[])?;
        Ok(())
    })?;
    if let Err(caught) = body {
        // an exception during the _action handler.  Break and reraise
        reraise_after(interp, caught, |interp| {
            method(interp, &this, "_break", &[]).map(drop)
        })?;
    }
    Ok(Value::none())
}

/// `except: <handler>; raise`.
fn reraise_after(
    interp: &mut Interpreter,
    caught: Caught,
    handler: impl FnOnce(&mut Interpreter) -> Result<()>,
) -> Result<()> {
    let error = caught.error.clone();
    caught.handle(interp, |interp, _| handler(interp))?;
    Err(error)
}

pub(super) fn barrier_wait_inner(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&BARRIER_WAIT_INNER, args)?;
    let this = b.req(0);
    let timeout = b.req(1);
    let predicate = super::support::native_instance(
        super::support::class(|c| &c.barrier_predicate)?,
        BarrierPredicate {
            barrier: this.clone(),
        },
    )?;
    let cond = attr(interp, &this, "_cond")?;
    let released = method(interp, &cond, "wait_for", &[predicate, timeout])?;
    if !truthy(interp, &released)? {
        // timed out.  Break the barrier
        method(interp, &this, "_break", &[])?;
        return Err(raise_global(interp, "BrokenBarrierError"));
    }
    if state_is(interp, &this, BinaryOp::Lt, 0)? {
        return Err(raise_global(interp, "BrokenBarrierError"));
    }
    check_assert(state_is(interp, &this, BinaryOp::Eq, 1)?, None)?;
    Ok(Value::none())
}

/// Native state of `Barrier._wait`'s `lambda : self._state != 0`.
pub(super) struct BarrierPredicate {
    barrier: Value,
}

/// `(lambda : self._state != 0)()`.
pub(super) fn barrier_predicate_call(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (this, rest) = super::args::receiver(args)?;
    if !rest.is_empty() {
        return Err(type_error(format!(
            "Barrier._wait.<locals>.<lambda>() takes 0 positional arguments but {} were given",
            rest.len()
        )));
    }
    let barrier = crate::builtin_modules::macros::native_state::with_native_state::<
        BarrierPredicate,
        _,
    >(this, "function", |s| Ok(s.barrier.clone()))?;
    let state = attr(interp, &barrier, "_state")?;
    binary(interp, &state, BinaryOp::Ne, &int(0))
}

pub(super) fn barrier_exit(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&BARRIER_EXIT, args)?.req(0);
    let count = attr(interp, &this, "_count")?;
    if compare(interp, &count, BinaryOp::Eq, &int(0))? && draining_or_resetting(interp, &this)? {
        //resetting or draining
        set_attr(interp, &this, "_state", int(0))?;
        let cond = attr(interp, &this, "_cond")?;
        method(interp, &cond, "notify_all", &[])?;
    }
    Ok(Value::none())
}

pub(super) fn barrier_reset(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&BARRIER_RESET, args)?.req(0);
    let cond = attr(interp, &this, "_cond")?;
    with_cm(interp, &cond, |interp| {
        let count = attr(interp, &this, "_count")?;
        if compare(interp, &count, BinaryOp::Gt, &int(0))? {
            if state_is(interp, &this, BinaryOp::Eq, 0)? {
                //reset the barrier, waking up threads
                set_attr(interp, &this, "_state", int(-1))?;
            } else if state_is(interp, &this, BinaryOp::Eq, -2)? {
                //was broken, set it to reset state
                //which clears when the last thread exits
                set_attr(interp, &this, "_state", int(-1))?;
            }
        } else {
            set_attr(interp, &this, "_state", int(0))?;
        }
        let cond = attr(interp, &this, "_cond")?;
        method(interp, &cond, "notify_all", &[])?;
        Ok(())
    })?;
    Ok(Value::none())
}

pub(super) fn barrier_abort(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&BARRIER_ABORT, args)?.req(0);
    let cond = attr(interp, &this, "_cond")?;
    with_cm(interp, &cond, |interp| method(interp, &this, "_break", &[]))?;
    Ok(Value::none())
}

pub(super) fn barrier_break(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&BARRIER_BREAK, args)?.req(0);
    // An internal error was detected.  The barrier is set to
    // a broken state all parties awakened.
    set_attr(interp, &this, "_state", int(-2))?;
    let cond = attr(interp, &this, "_cond")?;
    method(interp, &cond, "notify_all", &[])?;
    Ok(Value::none())
}

pub(super) fn barrier_parties(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&BARRIER_PARTIES, args)?.req(0);
    attr(interp, &this, "_parties")
}

pub(super) fn barrier_n_waiting(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = bind(&BARRIER_N_WAITING, args)?.req(0);
    // We don't need synchronization here since this is an ephemeral result
    // anyway.  It returns the correct value in the steady state.
    if state_is(interp, &this, BinaryOp::Eq, 0)? {
        return attr(interp, &this, "_count");
    }
    Ok(int(0))
}

pub(super) fn barrier_broken(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&BARRIER_BROKEN, args)?.req(0);
    let state = attr(interp, &this, "_state")?;
    binary(interp, &state, BinaryOp::Eq, &int(-2))
}
