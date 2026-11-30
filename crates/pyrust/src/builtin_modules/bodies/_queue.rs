// `_queue` module — 100% native Rust port of CPython 3.12.3's
// `Modules/_queuemodule.c` (issue #3556): the `Empty` exception and the
// reentrant, unbounded `SimpleQueue`, which `Lib/queue.py` re-exports.
//
// As in C, the queue is a plain item list plus a lock that a blocked `get()`
// waits on: `put()` releases the lock when a getter may be waiting, and the
// wait happens in `NativeLock::acquire`, which releases the GIL, so other
// Python threads keep running.  The instance state is created by `__new__`,
// so subclasses that override `__init__` without calling `super()` still
// work.
//
// Deliberate difference: a blocking, untimed `get()` of an empty queue with
// no other thread running raises `RuntimeError` instead of deadlocking
// (`NativeLock`).
//
// Reference: <https://docs.python.org/3.12/library/queue.html>

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use pyrust_derive::pyrust_module;

use crate::builtin_modules::bz2::support::call;
use crate::builtin_modules::macros::native_state::{has_native_state, set_native_state};
use crate::builtin_modules::queue::docs;
use crate::builtin_modules::threading::args::{no_args, parse_optional, receiver};
use crate::builtin_modules::threading::lock::{PY_TIMEOUT_MAX_US, timeout_ns};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, NativeLock, value_type_name_str};
use crate::value::{PyClass, PyInstance, Value, ValueKind};

/// Native state of a `_queue.SimpleQueue` (or subclass) instance.
struct SimpleQueueState {
    /// `lst`: the queued items, oldest first.
    items: RefCell<VecDeque<Value>>,
    /// `lock`: held by the queue while no `put()` has released it for a
    /// waiting `get()`.
    lock: Arc<NativeLock>,
    /// `locked`: `lock` is held on behalf of a (possibly future) getter, so
    /// the next `put()` must release it.
    locked: Cell<bool>,
}

const FNAME_PUT: &str = "put";
const FNAME_GET: &str = "get";

fn type_error(msg: impl Into<String>) -> PyError {
    PyError::named("TypeError", msg.into())
}

fn type_name(value: &Value) -> String {
    value_type_name_str(value).to_string()
}

/// The `SimpleQueue` state of `value`, or the `TypeError` of a C method
/// called on something else.
fn with_state<R>(
    value: &Value,
    method: &str,
    f: impl FnOnce(&SimpleQueueState) -> Result<R>,
) -> Result<R> {
    if !has_native_state::<SimpleQueueState>(value) {
        return Err(type_error(format!(
            "descriptor '{method}' for '_queue.SimpleQueue' objects doesn't apply to a '{}' object",
            type_name(value)
        )));
    }
    crate::builtin_modules::macros::native_state::with_native_state::<SimpleQueueState, _>(
        value,
        "_queue.SimpleQueue",
        f,
    )
}

/// Argument Clinic's unpacking of `params` (positional or keyword) after the
/// receiver, the first `required` of which have no default.
fn unpack(
    fname: &str,
    params: &[&str],
    required: usize,
    rest: &[ExpandedCallArg],
) -> Result<Vec<Option<Value>>> {
    let slots = parse_optional(fname, params, rest)?;
    for (i, name) in params.iter().enumerate().take(required) {
        if slots[i].is_none() {
            return Err(type_error(format!(
                "{fname}() missing required argument '{name}' (pos {})",
                i + 1
            )));
        }
    }
    Ok(slots)
}

/// How long a `get()` may wait.
#[derive(Clone, Copy)]
enum Wait {
    /// `block=False`.
    No,
    /// `block=True, timeout=None`.
    Forever,
    /// `block=True, timeout=<seconds>`.
    Until(Instant),
}

impl Wait {
    /// The `timeout` argument of [`NativeLock::acquire`] for the time left.
    fn remaining(self) -> Option<f64> {
        match self {
            Wait::No => Some(0.0),
            Wait::Forever => None,
            Wait::Until(deadline) => Some(
                deadline
                    .saturating_duration_since(Instant::now())
                    .as_secs_f64(),
            ),
        }
    }
}

fn parse_wait(interp: &mut Interpreter, block: &Value, timeout: &Value) -> Result<Wait> {
    if !interp.truthy_value(block)? {
        return Ok(Wait::No);
    }
    if timeout.is_none() {
        return Ok(Wait::Forever);
    }
    let ns = timeout_ns(interp, timeout)?;
    if ns < 0 {
        return Err(PyError::named(
            "ValueError",
            "'timeout' must be a non-negative number",
        ));
    }
    let micros = ns / 1000 + i64::from(ns % 1000 != 0);
    if micros > PY_TIMEOUT_MAX_US {
        return Err(PyError::named(
            "OverflowError",
            "timeout value is too large",
        ));
    }
    Ok(Wait::Until(
        Instant::now() + Duration::from_nanos(ns as u64),
    ))
}

/// `raise Empty`.
fn empty_error(interp: &mut Interpreter) -> PyError {
    let class = EMPTY.with(|slot| slot.borrow().clone());
    match class
        .ok_or_else(|| PyError::runtime("_queue: module is not initialised".into()))
        .and_then(|class| call(interp, class, &[]))
    {
        Ok(exc) => PyError::raised(exc),
        Err(err) => err,
    }
}

fn put_impl(this: &Value, item: Value) -> Result<Value> {
    with_state(this, "put", |state| {
        state.items.borrow_mut().push_back(item);
        if state.locked.get() {
            // A get() may be waiting, wake it up.
            state.locked.set(false);
            state.lock.release()?;
        }
        Ok(Value::none())
    })
}

fn get_impl(interp: &mut Interpreter, this: &Value, wait: Wait) -> Result<Value> {
    let (lock, ()) = with_state(this, "get", |state| Ok((Arc::clone(&state.lock), ())))?;
    loop {
        let popped = with_state(this, "get", |state| {
            let item = state.items.borrow_mut().pop_front();
            if item.is_some() && state.locked.get() {
                // Pass the wake-up on to the next waiting get().
                state.locked.set(false);
                state.lock.release()?;
            }
            Ok(item)
        })?;
        if let Some(item) = popped {
            return Ok(item);
        }
        // First a simple non-blocking try, then (with the GIL released) a
        // wait for a put().
        let mut acquired = lock.acquire(interp, false, Some(0.0))?;
        if !acquired && !matches!(wait, Wait::No) {
            acquired = lock.acquire(interp, true, wait.remaining())?;
        }
        if !acquired {
            return Err(empty_error(interp));
        }
        with_state(this, "get", |state| {
            state.locked.set(true);
            Ok(())
        })?;
    }
}

/// `SimpleQueue.__new__(cls, *args, **kwargs)`.
fn new_instance(args: &[ExpandedCallArg]) -> Result<Value> {
    let Some((cls, rest)) = args.split_first() else {
        return Err(type_error("SimpleQueue.__new__(): not enough arguments"));
    };
    let ValueKind::PyClass(cls) = cls.value.kind() else {
        return Err(type_error(format!(
            "SimpleQueue.__new__(X): X is not a type object ({})",
            type_name(&cls.value)
        )));
    };
    let base = simple_queue_class()?;
    if !crate::interpreter::class_is_subclass_of(cls, &base) {
        let name = cls.borrow().name.clone();
        return Err(type_error(format!(
            "SimpleQueue.__new__({name}): {name} is not a subtype of _queue.SimpleQueue"
        )));
    }
    // `type == &simplequeue_type || type->tp_init == simplequeue_type.tp_init`
    let init_overridden = match (
        crate::interpreter::lookup_class_attr(cls, "__init__"),
        crate::interpreter::lookup_class_attr(&base, "__init__"),
    ) {
        (Some(own), Some(inherited)) => !own.is_identical_to(&inherited),
        (None, None) => false,
        _ => true,
    };
    if !init_overridden {
        if rest.iter().any(|a| a.name.is_none()) {
            return Err(type_error("SimpleQueue() takes no positional arguments"));
        }
        if !rest.is_empty() {
            return Err(type_error("SimpleQueue() takes no keyword arguments"));
        }
    }
    let instance = Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: Rc::clone(cls),
        attrs: pyrust_core::InstanceAttrs::new(),
    })));
    set_native_state(
        &instance,
        SimpleQueueState {
            items: RefCell::new(VecDeque::new()),
            lock: NativeLock::new(),
            locked: Cell::new(false),
        },
    )?;
    Ok(instance)
}

pyrust_core::gil_local! {
    static SIMPLE_QUEUE: RefCell<Option<Rc<RefCell<PyClass>>>> = const { RefCell::new(None) };
    static EMPTY: RefCell<Option<Value>> = const { RefCell::new(None) };
}

/// The `_queue.SimpleQueue` class of this interpreter.
fn simple_queue_class() -> Result<Rc<RefCell<PyClass>>> {
    SIMPLE_QUEUE
        .with(|slot| slot.borrow().clone())
        .ok_or_else(|| PyError::runtime("_queue: module is not initialised".into()))
}

pub(crate) fn post_load_init(
    _interp: &mut Interpreter,
    module: &Rc<RefCell<crate::value::PyModule>>,
) -> Result<()> {
    let value = module.borrow().get_attr_value("SimpleQueue");
    let Some(ValueKind::PyClass(class)) = value.as_ref().map(Value::kind) else {
        return Err(PyError::runtime("_queue: SimpleQueue is missing".into()));
    };
    SIMPLE_QUEUE.with(|slot| *slot.borrow_mut() = Some(Rc::clone(class)));
    let empty = module.borrow().get_attr_value("Empty");
    EMPTY.with(|slot| *slot.borrow_mut() = empty);
    Ok(())
}

/// The docstring of a native `_queue` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::simple_callable_doc(registry_key)
}

pyrust_module! {
    /// Exception raised by Queue.get(block=0)/get_nowait().
    exception Empty;

    class SimpleQueue {
        constants {
            "__doc__" => Value::string(docs::SIMPLE_QUEUE_DOC),
        }

        fn __new__(args) -> Result<Value> {
            let _ = _interp;
            new_instance(args)
        }

        fn put(args) -> Result<Value> {
            let (this, rest) = receiver(args)?;
            let slots = unpack(FNAME_PUT, &["item", "block", "timeout"], 1, rest)?;
            let item = slots[0].clone().unwrap_or_else(Value::none);
            let _ = _interp;
            put_impl(this, item)
        }

        fn put_nowait(args) -> Result<Value> {
            let (this, rest) = receiver(args)?;
            let slots = unpack("put_nowait", &["item"], 1, rest)?;
            let item = slots[0].clone().unwrap_or_else(Value::none);
            let _ = _interp;
            put_impl(this, item)
        }

        fn get(args) -> Result<Value> {
            let (this, rest) = receiver(args)?;
            let slots = unpack(FNAME_GET, &["block", "timeout"], 0, rest)?;
            let block = slots[0].clone().unwrap_or_else(|| Value::bool_(true));
            let timeout = slots[1].clone().unwrap_or_else(Value::none);
            with_state(this, "get", |_| Ok(()))?;
            let wait = parse_wait(_interp, &block, &timeout)?;
            get_impl(_interp, this, wait)
        }

        fn get_nowait(args) -> Result<Value> {
            let (this, rest) = receiver(args)?;
            if !rest.is_empty() {
                return Err(type_error("get_nowait() takes no arguments"));
            }
            with_state(this, "get_nowait", |_| Ok(()))?;
            get_impl(_interp, this, Wait::No)
        }

        fn empty(args) -> Result<Value> {
            let (this, rest) = receiver(args)?;
            no_args("SimpleQueue.empty", rest)?;
            let _ = _interp;
            with_state(this, "empty", |s| Ok(Value::bool_(s.items.borrow().is_empty())))
        }

        fn qsize(args) -> Result<Value> {
            let (this, rest) = receiver(args)?;
            no_args("SimpleQueue.qsize", rest)?;
            let _ = _interp;
            with_state(this, "qsize", |s| Ok(Value::int(s.items.borrow().len() as i64)))
        }

        #[classmethod]
        fn __class_getitem__(args) -> Result<Value> {
            let (cls, rest) = receiver(args)?;
            if rest.len() != 1 || rest[0].name.is_some() {
                return Err(type_error(format!(
                    "SimpleQueue.__class_getitem__() takes exactly one argument ({} given)",
                    rest.len()
                )));
            }
            let types_mod = _interp.load_module("types")?;
            let alias = _interp.get_attr(&types_mod, "GenericAlias")?;
            call(_interp, alias, &[cls.clone(), rest[0].value.clone()])
        }
    }
}
