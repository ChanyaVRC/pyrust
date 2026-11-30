//! The `def`s of `Lib/queue.py`: `Queue`, `PriorityQueue`, `LifoQueue` and
//! `_PySimpleQueue`.
//!
//! As in the source, the state lives in the instance `__dict__` (`maxsize`,
//! `mutex`, `not_empty`, `not_full`, `all_tasks_done`, `unfinished_tasks`,
//! `queue`), the methods call each other through the instance
//! (`self._qsize()`, `self.not_full.wait()`) and the module globals
//! (`threading`, `deque`, `heappush`, `heappop`, `time`, `Empty`, `Full`) are
//! read at call time, so subclasses overriding `_init` / `_qsize` / `_put` /
//! `_get` and patched globals behave as in CPython.  Every blocking wait ends
//! in a `Condition.wait()` on a `_thread.lock`, which releases the GIL.

use std::cell::RefCell;
use std::rc::Rc;

use crate::ast::BinaryOp;
use crate::builtin_modules::bz2::support::{call, call_kw, compare, method, truthy, value_error};
use crate::builtin_modules::threading::args::{Sig, bind, sig};
use crate::builtin_modules::threading::support::with_cm;
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, Value};

pyrust_core::gil_local! {
    static MODULE: RefCell<Option<Rc<RefCell<PyModule>>>> = const { RefCell::new(None) };
}

/// Remember the module whose globals the methods read.
pub(super) fn install(module: &Rc<RefCell<PyModule>>) {
    MODULE.with(|slot| *slot.borrow_mut() = Some(Rc::clone(module)));
}

/// A global of the `queue` module, read when the source reads it.
fn global(name: &str) -> Result<Value> {
    let module = MODULE
        .with(|slot| slot.borrow().clone())
        .ok_or_else(|| PyError::runtime("queue: module is not initialised".into()))?;
    let value = module.borrow().get_attr_value(name);
    value.ok_or_else(|| PyError::named("NameError", format!("name '{name}' is not defined")))
}

/// `raise <global exception class>` without arguments.
fn raise_global(interp: &mut Interpreter, name: &str) -> PyError {
    match global(name).and_then(|class| call(interp, class, &[])) {
        Ok(exc) => PyError::raised(exc),
        Err(err) => err,
    }
}

fn int(n: i64) -> Value {
    Value::int(n)
}

fn attr(interp: &mut Interpreter, target: &Value, name: &str) -> Result<Value> {
    interp.get_attr(target, name)
}

fn set_attr(interp: &mut Interpreter, target: &Value, name: &str, value: Value) -> Result<()> {
    interp.assign_attr(target.clone(), name, value)
}

fn binary(interp: &mut Interpreter, a: &Value, op: BinaryOp, b: &Value) -> Result<Value> {
    interp.eval_binary(a.clone(), op, b.clone())
}

/// `len(obj)`.
fn py_len(interp: &mut Interpreter, obj: &Value) -> Result<Value> {
    let builtins = interp.load_module("builtins")?;
    let len = interp.get_attr(&builtins, "len")?;
    call(interp, len, std::slice::from_ref(obj))
}

/// `time()` (the `time.monotonic` global).
fn now(interp: &mut Interpreter) -> Result<Value> {
    let clock = global("time")?;
    call(interp, clock, &[])
}

/// `with mgr: body`, then the body's value (`None` when `__exit__`
/// suppressed an exception, which falls off the end of the `def`).
fn with_lock(
    interp: &mut Interpreter,
    mgr: &Value,
    body: impl FnOnce(&mut Interpreter) -> Result<Value>,
) -> Result<Value> {
    Ok(with_cm(interp, mgr, body)?.unwrap_or_else(Value::none))
}

const TIMEOUT_MSG: &str = "'timeout' must be a non-negative number";

// ---------------------------------------------------------------------------
// Queue
// ---------------------------------------------------------------------------

const QUEUE_INIT: Sig = sig("Queue.__init__", &["self", "maxsize"], 1);
const QUEUE_TASK_DONE: Sig = sig("Queue.task_done", &["self"], 0);
const QUEUE_JOIN: Sig = sig("Queue.join", &["self"], 0);
const QUEUE_QSIZE: Sig = sig("Queue.qsize", &["self"], 0);
const QUEUE_EMPTY: Sig = sig("Queue.empty", &["self"], 0);
const QUEUE_FULL: Sig = sig("Queue.full", &["self"], 0);
const QUEUE_PUT: Sig = sig("Queue.put", &["self", "item", "block", "timeout"], 2);
const QUEUE_GET: Sig = sig("Queue.get", &["self", "block", "timeout"], 2);
const QUEUE_PUT_NOWAIT: Sig = sig("Queue.put_nowait", &["self", "item"], 0);
const QUEUE_GET_NOWAIT: Sig = sig("Queue.get_nowait", &["self"], 0);
const QUEUE_INIT_HOOK: Sig = sig("Queue._init", &["self", "maxsize"], 0);
const QUEUE_QSIZE_HOOK: Sig = sig("Queue._qsize", &["self"], 0);
const QUEUE_PUT_HOOK: Sig = sig("Queue._put", &["self", "item"], 0);
const QUEUE_GET_HOOK: Sig = sig("Queue._get", &["self"], 0);

pub(super) fn queue_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&QUEUE_INIT, args)?;
    let this = b.req(0);
    let maxsize = b.or(1, || int(0));
    set_attr(interp, &this, "maxsize", maxsize.clone())?;
    method(interp, &this, "_init", &[maxsize])?;
    let threading = global("threading")?;
    let lock = attr(interp, &threading, "Lock")?;
    let mutex = call(interp, lock, &[])?;
    set_attr(interp, &this, "mutex", mutex.clone())?;
    for name in ["not_empty", "not_full", "all_tasks_done"] {
        let condition = attr(interp, &threading, "Condition")?;
        let cond = call(interp, condition, std::slice::from_ref(&mutex))?;
        set_attr(interp, &this, name, cond)?;
    }
    set_attr(interp, &this, "unfinished_tasks", int(0))?;
    Ok(Value::none())
}

pub(super) fn queue_task_done(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&QUEUE_TASK_DONE, args)?.req(0);
    let cond = attr(interp, &this, "all_tasks_done")?;
    with_lock(interp, &cond, |interp| {
        let pending = attr(interp, &this, "unfinished_tasks")?;
        let unfinished = binary(interp, &pending, BinaryOp::Sub, &int(1))?;
        if compare(interp, &unfinished, BinaryOp::Le, &int(0))? {
            if compare(interp, &unfinished, BinaryOp::Lt, &int(0))? {
                return Err(value_error("task_done() called too many times"));
            }
            let done = attr(interp, &this, "all_tasks_done")?;
            method(interp, &done, "notify_all", &[])?;
        }
        set_attr(interp, &this, "unfinished_tasks", unfinished)?;
        Ok(Value::none())
    })
}

pub(super) fn queue_join(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&QUEUE_JOIN, args)?.req(0);
    let cond = attr(interp, &this, "all_tasks_done")?;
    with_lock(interp, &cond, |interp| {
        loop {
            let pending = attr(interp, &this, "unfinished_tasks")?;
            if !truthy(interp, &pending)? {
                break;
            }
            let done = attr(interp, &this, "all_tasks_done")?;
            method(interp, &done, "wait", &[])?;
        }
        Ok(Value::none())
    })
}

pub(super) fn queue_qsize(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&QUEUE_QSIZE, args)?.req(0);
    let mutex = attr(interp, &this, "mutex")?;
    with_lock(interp, &mutex, |interp| {
        method(interp, &this, "_qsize", &[])
    })
}

pub(super) fn queue_empty(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&QUEUE_EMPTY, args)?.req(0);
    let mutex = attr(interp, &this, "mutex")?;
    with_lock(interp, &mutex, |interp| {
        let size = method(interp, &this, "_qsize", &[])?;
        Ok(Value::bool_(!truthy(interp, &size)?))
    })
}

pub(super) fn queue_full(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&QUEUE_FULL, args)?.req(0);
    let mutex = attr(interp, &this, "mutex")?;
    with_lock(interp, &mutex, |interp| {
        // `0 < self.maxsize <= self._qsize()`
        let maxsize = attr(interp, &this, "maxsize")?;
        let bounded = binary(interp, &int(0), BinaryOp::Lt, &maxsize)?;
        if !truthy(interp, &bounded)? {
            return Ok(bounded);
        }
        let size = method(interp, &this, "_qsize", &[])?;
        binary(interp, &maxsize, BinaryOp::Le, &size)
    })
}

/// `self._qsize() >= self.maxsize`.
fn at_capacity(interp: &mut Interpreter, this: &Value) -> Result<bool> {
    let size = method(interp, this, "_qsize", &[])?;
    let maxsize = attr(interp, this, "maxsize")?;
    compare(interp, &size, BinaryOp::Ge, &maxsize)
}

/// `not self._qsize()`.
fn is_empty(interp: &mut Interpreter, this: &Value) -> Result<bool> {
    let size = method(interp, this, "_qsize", &[])?;
    Ok(!truthy(interp, &size)?)
}

pub(super) fn queue_put(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&QUEUE_PUT, args)?;
    let this = b.req(0);
    let item = b.req(1);
    let block = b.or(2, || Value::bool_(true));
    let timeout = b.or_none(3);
    let cond = attr(interp, &this, "not_full")?;
    with_lock(interp, &cond, |interp| {
        let maxsize = attr(interp, &this, "maxsize")?;
        if compare(interp, &maxsize, BinaryOp::Gt, &int(0))? {
            if !truthy(interp, &block)? {
                if at_capacity(interp, &this)? {
                    return Err(raise_global(interp, "Full"));
                }
            } else if timeout.is_none() {
                while at_capacity(interp, &this)? {
                    let not_full = attr(interp, &this, "not_full")?;
                    method(interp, &not_full, "wait", &[])?;
                }
            } else if compare(interp, &timeout, BinaryOp::Lt, &int(0))? {
                return Err(value_error(TIMEOUT_MSG));
            } else {
                let clock = now(interp)?;
                let endtime = binary(interp, &clock, BinaryOp::Add, &timeout)?;
                while at_capacity(interp, &this)? {
                    let clock = now(interp)?;
                    let remaining = binary(interp, &endtime, BinaryOp::Sub, &clock)?;
                    if compare(interp, &remaining, BinaryOp::Le, &Value::float(0.0))? {
                        return Err(raise_global(interp, "Full"));
                    }
                    let not_full = attr(interp, &this, "not_full")?;
                    method(interp, &not_full, "wait", &[remaining])?;
                }
            }
        }
        method(interp, &this, "_put", &[item])?;
        let pending = attr(interp, &this, "unfinished_tasks")?;
        let pending = binary(interp, &pending, BinaryOp::Add, &int(1))?;
        set_attr(interp, &this, "unfinished_tasks", pending)?;
        let not_empty = attr(interp, &this, "not_empty")?;
        method(interp, &not_empty, "notify", &[])?;
        Ok(Value::none())
    })
}

pub(super) fn queue_get(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&QUEUE_GET, args)?;
    let this = b.req(0);
    let block = b.or(1, || Value::bool_(true));
    let timeout = b.or_none(2);
    let cond = attr(interp, &this, "not_empty")?;
    with_lock(interp, &cond, |interp| {
        if !truthy(interp, &block)? {
            if is_empty(interp, &this)? {
                return Err(raise_global(interp, "Empty"));
            }
        } else if timeout.is_none() {
            while is_empty(interp, &this)? {
                let not_empty = attr(interp, &this, "not_empty")?;
                method(interp, &not_empty, "wait", &[])?;
            }
        } else if compare(interp, &timeout, BinaryOp::Lt, &int(0))? {
            return Err(value_error(TIMEOUT_MSG));
        } else {
            let clock = now(interp)?;
            let endtime = binary(interp, &clock, BinaryOp::Add, &timeout)?;
            while is_empty(interp, &this)? {
                let clock = now(interp)?;
                let remaining = binary(interp, &endtime, BinaryOp::Sub, &clock)?;
                if compare(interp, &remaining, BinaryOp::Le, &Value::float(0.0))? {
                    return Err(raise_global(interp, "Empty"));
                }
                let not_empty = attr(interp, &this, "not_empty")?;
                method(interp, &not_empty, "wait", &[remaining])?;
            }
        }
        let item = method(interp, &this, "_get", &[])?;
        let not_full = attr(interp, &this, "not_full")?;
        method(interp, &not_full, "notify", &[])?;
        Ok(item)
    })
}

/// `return self.put(item, block=False)` of `put_nowait`.
fn put_block_false(interp: &mut Interpreter, this: &Value, item: Value) -> Result<Value> {
    let put = attr(interp, this, "put")?;
    call_kw(interp, put, &[item], &[("block", Value::bool_(false))])
}

pub(super) fn queue_put_nowait(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&QUEUE_PUT_NOWAIT, args)?;
    let this = b.req(0);
    let item = b.req(1);
    put_block_false(interp, &this, item)
}

/// `return self.get(block=False)` of `get_nowait`.
fn get_block_false(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let get = attr(interp, this, "get")?;
    call_kw(interp, get, &[], &[("block", Value::bool_(false))])
}

pub(super) fn queue_get_nowait(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = bind(&QUEUE_GET_NOWAIT, args)?.req(0);
    get_block_false(interp, &this)
}

// --- The `_init` / `_qsize` / `_put` / `_get` hooks ---------------------------

/// `self.queue = deque()` (`Queue`) or `self.queue = []` (the others).
fn init_with(
    interp: &mut Interpreter,
    sig: &Sig,
    args: &[ExpandedCallArg],
    list: bool,
) -> Result<Value> {
    let this = bind(sig, args)?.req(0);
    let queue = if list {
        Value::list(Vec::new())
    } else {
        let deque = global("deque")?;
        call(interp, deque, &[])?
    };
    set_attr(interp, &this, "queue", queue)?;
    Ok(Value::none())
}

pub(super) fn queue_hook_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    init_with(interp, &QUEUE_INIT_HOOK, args, false)
}

/// Which `PriorityQueue` / `LifoQueue` hook is being bound (for the
/// `TypeError` wording of a bad call).
#[derive(Clone, Copy)]
pub(super) enum ListHook {
    Priority,
    Lifo,
}

const PQ_INIT: Sig = sig("PriorityQueue._init", &["self", "maxsize"], 0);
const PQ_QSIZE: Sig = sig("PriorityQueue._qsize", &["self"], 0);
const PQ_PUT: Sig = sig("PriorityQueue._put", &["self", "item"], 0);
const PQ_GET: Sig = sig("PriorityQueue._get", &["self"], 0);
const LQ_INIT: Sig = sig("LifoQueue._init", &["self", "maxsize"], 0);
const LQ_QSIZE: Sig = sig("LifoQueue._qsize", &["self"], 0);
const LQ_PUT: Sig = sig("LifoQueue._put", &["self", "item"], 0);
const LQ_GET: Sig = sig("LifoQueue._get", &["self"], 0);

fn hook_sigs(kind: ListHook) -> [&'static Sig; 4] {
    match kind {
        ListHook::Priority => [&PQ_INIT, &PQ_QSIZE, &PQ_PUT, &PQ_GET],
        ListHook::Lifo => [&LQ_INIT, &LQ_QSIZE, &LQ_PUT, &LQ_GET],
    }
}

pub(super) fn list_init(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    kind: ListHook,
) -> Result<Value> {
    init_with(interp, hook_sigs(kind)[0], args, true)
}

/// `len(self.queue)` (`_qsize` of every variant).
pub(super) fn hook_qsize(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    kind: Option<ListHook>,
) -> Result<Value> {
    let sig = kind.map_or(&QUEUE_QSIZE_HOOK, |kind| hook_sigs(kind)[1]);
    let this = bind(sig, args)?.req(0);
    let queue = attr(interp, &this, "queue")?;
    py_len(interp, &queue)
}

/// `self.queue.append(item)` (`Queue`, `LifoQueue`), `heappush(self.queue,
/// item)` (`PriorityQueue`).
pub(super) fn hook_put(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    kind: Option<ListHook>,
) -> Result<Value> {
    let sig = kind.map_or(&QUEUE_PUT_HOOK, |kind| hook_sigs(kind)[2]);
    let mut b = bind(sig, args)?;
    let this = b.req(0);
    let item = b.req(1);
    let queue = attr(interp, &this, "queue")?;
    if matches!(kind, Some(ListHook::Priority)) {
        let push = global("heappush")?;
        call(interp, push, &[queue, item])?;
    } else {
        method(interp, &queue, "append", &[item])?;
    }
    Ok(Value::none())
}

/// `self.queue.popleft()` (`Queue`), `heappop(self.queue)`
/// (`PriorityQueue`), `self.queue.pop()` (`LifoQueue`).
pub(super) fn hook_get(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    kind: Option<ListHook>,
) -> Result<Value> {
    let sig = kind.map_or(&QUEUE_GET_HOOK, |kind| hook_sigs(kind)[3]);
    let this = bind(sig, args)?.req(0);
    let queue = attr(interp, &this, "queue")?;
    match kind {
        None => method(interp, &queue, "popleft", &[]),
        Some(ListHook::Priority) => {
            let pop = global("heappop")?;
            call(interp, pop, &[queue])
        }
        Some(ListHook::Lifo) => method(interp, &queue, "pop", &[]),
    }
}

// ---------------------------------------------------------------------------
// _PySimpleQueue
// ---------------------------------------------------------------------------

const PSQ_INIT: Sig = sig("_PySimpleQueue.__init__", &["self"], 0);
const PSQ_PUT: Sig = sig(
    "_PySimpleQueue.put",
    &["self", "item", "block", "timeout"],
    2,
);
const PSQ_GET: Sig = sig("_PySimpleQueue.get", &["self", "block", "timeout"], 2);
const PSQ_PUT_NOWAIT: Sig = sig("_PySimpleQueue.put_nowait", &["self", "item"], 0);
const PSQ_GET_NOWAIT: Sig = sig("_PySimpleQueue.get_nowait", &["self"], 0);
const PSQ_EMPTY: Sig = sig("_PySimpleQueue.empty", &["self"], 0);
const PSQ_QSIZE: Sig = sig("_PySimpleQueue.qsize", &["self"], 0);

pub(super) fn psq_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&PSQ_INIT, args)?.req(0);
    let deque = global("deque")?;
    let queue = call(interp, deque, &[])?;
    set_attr(interp, &this, "_queue", queue)?;
    let threading = global("threading")?;
    let semaphore = attr(interp, &threading, "Semaphore")?;
    let count = call(interp, semaphore, &[int(0)])?;
    set_attr(interp, &this, "_count", count)?;
    Ok(Value::none())
}

pub(super) fn psq_put(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&PSQ_PUT, args)?;
    let this = b.req(0);
    let item = b.req(1);
    let queue = attr(interp, &this, "_queue")?;
    method(interp, &queue, "append", &[item])?;
    let count = attr(interp, &this, "_count")?;
    method(interp, &count, "release", &[])?;
    Ok(Value::none())
}

pub(super) fn psq_get(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&PSQ_GET, args)?;
    let this = b.req(0);
    let block = b.or(1, || Value::bool_(true));
    let timeout = b.or_none(2);
    if !timeout.is_none() && compare(interp, &timeout, BinaryOp::Lt, &int(0))? {
        return Err(value_error(TIMEOUT_MSG));
    }
    let count = attr(interp, &this, "_count")?;
    let got = method(interp, &count, "acquire", &[block, timeout])?;
    if !truthy(interp, &got)? {
        return Err(raise_global(interp, "Empty"));
    }
    let queue = attr(interp, &this, "_queue")?;
    method(interp, &queue, "popleft", &[])
}

pub(super) fn psq_put_nowait(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&PSQ_PUT_NOWAIT, args)?;
    let this = b.req(0);
    let item = b.req(1);
    put_block_false(interp, &this, item)
}

pub(super) fn psq_get_nowait(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&PSQ_GET_NOWAIT, args)?.req(0);
    get_block_false(interp, &this)
}

pub(super) fn psq_empty(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&PSQ_EMPTY, args)?.req(0);
    let queue = attr(interp, &this, "_queue")?;
    let size = py_len(interp, &queue)?;
    Ok(Value::bool_(compare(interp, &size, BinaryOp::Eq, &int(0))?))
}

pub(super) fn psq_qsize(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&PSQ_QSIZE, args)?.req(0);
    let queue = attr(interp, &this, "_queue")?;
    py_len(interp, &queue)
}

/// `classmethod(types.GenericAlias)`: `GenericAlias(cls, *args)`.
pub(super) fn class_getitem(
    interp: &mut Interpreter,
    cls: &Value,
    args: &[Value],
) -> Result<Value> {
    let types = interp.load_module("types")?;
    let alias = attr(interp, &types, "GenericAlias")?;
    let mut all = Vec::with_capacity(args.len() + 1);
    all.push(cls.clone());
    all.extend_from_slice(args);
    call(interp, alias, &all)
}
