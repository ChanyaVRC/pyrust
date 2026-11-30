// `queue` module — 100% native Rust port of CPython 3.12.3's `Lib/queue.py`
// (issues #3208, #3556); no Python source is injected.
//
// The public surface is the source's: `Queue`, `PriorityQueue`, `LifoQueue`,
// `Full`, the C `_queue.Empty` / `_queue.SimpleQueue` re-exported as
// `Empty` / `SimpleQueue` (`_queue.rs`, `Modules/_queuemodule.c`), the
// pure-Python `_PySimpleQueue` and the source's imports (`threading`,
// `types`, `deque`, `heappush`, `heappop`, `time`), in the source's
// namespace order.
//
// As in the source, the classes keep their state in the instance `__dict__`
// (`maxsize`, `mutex`, `not_empty`, `not_full`, `all_tasks_done`,
// `unfinished_tasks`, `queue`), the methods call each other through the
// instance and the module globals are read at call time, so subclasses
// overriding `_init` / `_qsize` / `_put` / `_get` and patched globals behave as
// in CPython.  Blocking `put()` / `get()` / `join()` wait on a
// `threading.Condition`, i.e. on a `_thread.lock` acquire with the GIL
// released.
//
// Layout of `bodies/queue/`: `methods` (the `def`s), `docs` (CPython's
// docstrings, also those of `_queue`).
//
// Reference: <https://docs.python.org/3.12/library/queue.html>

#[path = "queue/docs.rs"]
pub(crate) mod docs;
#[path = "queue/methods.rs"]
mod methods;

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::Result;
use crate::interpreter::builtin_args::PyValueRef;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, Value};

use methods::ListHook;

/// `__all__`.
const ALL: [&str; 6] = [
    "Empty",
    "Full",
    "Queue",
    "PriorityQueue",
    "LifoQueue",
    "SimpleQueue",
];

/// Module attributes in CPython's namespace order.
const MODULE_ORDER: [&str; 15] = [
    "__doc__",
    "threading",
    "types",
    "deque",
    "heappush",
    "heappop",
    "time",
    "SimpleQueue",
    "__all__",
    "Empty",
    "Full",
    "Queue",
    "PriorityQueue",
    "LifoQueue",
    "_PySimpleQueue",
];

/// The docstring of a native `queue` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

/// Bind what `Lib/queue.py` gets from its imports and module-level
/// statements, and put the namespace in CPython's order.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    methods::install(module);
    // import threading; import types; from collections import deque;
    // from heapq import heappush, heappop; from time import monotonic as time;
    // from _queue import SimpleQueue, Empty
    let threading = interp.load_module("threading")?;
    let types = interp.load_module("types")?;
    let collections = interp.load_module("collections")?;
    let deque = interp.get_attr(&collections, "deque")?;
    let heapq = interp.load_module("heapq")?;
    let heappush = interp.get_attr(&heapq, "heappush")?;
    let heappop = interp.get_attr(&heapq, "heappop")?;
    let time_mod = interp.load_module("time")?;
    let monotonic = interp.get_attr(&time_mod, "monotonic")?;
    let c_queue = interp.load_module("_queue")?;
    let simple_queue = interp.get_attr(&c_queue, "SimpleQueue")?;
    let empty = interp.get_attr(&c_queue, "Empty")?;
    {
        let mut m = module.borrow_mut();
        for (name, value) in [
            ("__doc__", Value::string(docs::MODULE_DOC)),
            ("threading", threading),
            ("types", types),
            ("deque", deque),
            ("heappush", heappush),
            ("heappop", heappop),
            ("time", monotonic),
            ("SimpleQueue", simple_queue),
            (
                "__all__",
                Value::list(ALL.iter().map(|name| Value::string(*name)).collect()),
            ),
            ("Empty", empty),
        ] {
            m.insert_attr(name.to_string(), value);
        }
        let attrs = &mut m.attrs;
        for name in MODULE_ORDER.iter().rev() {
            if let Some(value) = attrs.shift_remove(*name) {
                attrs.shift_insert(0, (*name).to_string(), value);
            }
        }
    }
    Ok(())
}

pyrust_module! {
    /// Exception raised by Queue.put(block=0)/put_nowait().
    exception Full;

    class Queue {
        constants {
            "__doc__" => Value::string(docs::QUEUE_DOC),
        }

        fn __init__(args) -> Result<Value> {
            methods::queue_init(_interp, args)
        }

        fn task_done(args) -> Result<Value> {
            methods::queue_task_done(_interp, args)
        }

        fn join(args) -> Result<Value> {
            methods::queue_join(_interp, args)
        }

        fn qsize(args) -> Result<Value> {
            methods::queue_qsize(_interp, args)
        }

        fn empty(args) -> Result<Value> {
            methods::queue_empty(_interp, args)
        }

        fn full(args) -> Result<Value> {
            methods::queue_full(_interp, args)
        }

        fn put(args) -> Result<Value> {
            methods::queue_put(_interp, args)
        }

        fn get(args) -> Result<Value> {
            methods::queue_get(_interp, args)
        }

        fn put_nowait(args) -> Result<Value> {
            methods::queue_put_nowait(_interp, args)
        }

        fn get_nowait(args) -> Result<Value> {
            methods::queue_get_nowait(_interp, args)
        }

        fn _init(args) -> Result<Value> {
            methods::queue_hook_init(_interp, args)
        }

        fn _qsize(args) -> Result<Value> {
            methods::hook_qsize(_interp, args, None)
        }

        fn _put(args) -> Result<Value> {
            methods::hook_put(_interp, args, None)
        }

        fn _get(args) -> Result<Value> {
            methods::hook_get(_interp, args, None)
        }

        #[classmethod]
        fn __class_getitem__(
            #[positional_only] cls: PyValueRef<'_>,
            #[varargs] rest: &[Value],
        ) -> Result<Value> {
            methods::class_getitem(_interp, cls.0, rest)
        }
    }

    class PriorityQueue("Queue") {
        constants {
            "__doc__" => Value::string(docs::PRIORITY_QUEUE_DOC),
        }

        fn _init(args) -> Result<Value> {
            methods::list_init(_interp, args, ListHook::Priority)
        }

        fn _qsize(args) -> Result<Value> {
            methods::hook_qsize(_interp, args, Some(ListHook::Priority))
        }

        fn _put(args) -> Result<Value> {
            methods::hook_put(_interp, args, Some(ListHook::Priority))
        }

        fn _get(args) -> Result<Value> {
            methods::hook_get(_interp, args, Some(ListHook::Priority))
        }
    }

    class LifoQueue("Queue") {
        constants {
            "__doc__" => Value::string(docs::LIFO_QUEUE_DOC),
        }

        fn _init(args) -> Result<Value> {
            methods::list_init(_interp, args, ListHook::Lifo)
        }

        fn _qsize(args) -> Result<Value> {
            methods::hook_qsize(_interp, args, Some(ListHook::Lifo))
        }

        fn _put(args) -> Result<Value> {
            methods::hook_put(_interp, args, Some(ListHook::Lifo))
        }

        fn _get(args) -> Result<Value> {
            methods::hook_get(_interp, args, Some(ListHook::Lifo))
        }
    }

    class _PySimpleQueue {
        constants {
            "__doc__" => Value::string(docs::PY_SIMPLE_QUEUE_DOC),
        }

        fn __init__(args) -> Result<Value> {
            methods::psq_init(_interp, args)
        }

        fn put(args) -> Result<Value> {
            methods::psq_put(_interp, args)
        }

        fn get(args) -> Result<Value> {
            methods::psq_get(_interp, args)
        }

        fn put_nowait(args) -> Result<Value> {
            methods::psq_put_nowait(_interp, args)
        }

        fn get_nowait(args) -> Result<Value> {
            methods::psq_get_nowait(_interp, args)
        }

        fn empty(args) -> Result<Value> {
            methods::psq_empty(_interp, args)
        }

        fn qsize(args) -> Result<Value> {
            methods::psq_qsize(_interp, args)
        }

        #[classmethod]
        fn __class_getitem__(
            #[positional_only] cls: PyValueRef<'_>,
            #[varargs] rest: &[Value],
        ) -> Result<Value> {
            methods::class_getitem(_interp, cls.0, rest)
        }
    }
}
