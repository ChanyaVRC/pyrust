//! CPython 3.12.3's docstrings for `queue` and `_queue` (`Lib/queue.py`,
//! `Modules/_queuemodule.c`), read back by `__doc__`.
pub(super) const MODULE_DOC: &str = r#"A multi-producer, multi-consumer queue."#;
pub(super) const QUEUE_DOC: &str = r#"Create a queue object with a given maximum size.

    If maxsize is <= 0, the queue size is infinite.
    "#;
pub(super) const PRIORITY_QUEUE_DOC: &str = r#"Variant of Queue that retrieves open entries in priority order (lowest first).

    Entries are typically tuples of the form:  (priority number, data).
    "#;
pub(super) const LIFO_QUEUE_DOC: &str =
    r#"Variant of Queue that retrieves most recently added entries first."#;
pub(super) const PY_SIMPLE_QUEUE_DOC: &str = r#"Simple, unbounded FIFO queue.

    This pure Python implementation is not reentrant.
    "#;
pub(crate) const SIMPLE_QUEUE_DOC: &str = r#"Simple, unbounded, reentrant FIFO queue."#;
/// The docstring of a native `queue` callable, by registry name
/// (`Some(None)`: registered, without a docstring).
pub(super) fn callable_doc(registry_key: &str) -> Option<Option<&'static str>> {
    let name = registry_key.strip_prefix("queue.")?;
    Some(match name {
        "Queue.__init__" => None,
        "Queue.task_done" => Some(
            r#"Indicate that a formerly enqueued task is complete.

        Used by Queue consumer threads.  For each get() used to fetch a task,
        a subsequent call to task_done() tells the queue that the processing
        on the task is complete.

        If a join() is currently blocking, it will resume when all items
        have been processed (meaning that a task_done() call was received
        for every item that had been put() into the queue).

        Raises a ValueError if called more times than there were items
        placed in the queue.
        "#,
        ),
        "Queue.join" => Some(
            r#"Blocks until all items in the Queue have been gotten and processed.

        The count of unfinished tasks goes up whenever an item is added to the
        queue. The count goes down whenever a consumer thread calls task_done()
        to indicate the item was retrieved and all work on it is complete.

        When the count of unfinished tasks drops to zero, join() unblocks.
        "#,
        ),
        "Queue.qsize" => Some(r#"Return the approximate size of the queue (not reliable!)."#),
        "Queue.empty" => Some(
            r#"Return True if the queue is empty, False otherwise (not reliable!).

        This method is likely to be removed at some point.  Use qsize() == 0
        as a direct substitute, but be aware that either approach risks a race
        condition where a queue can grow before the result of empty() or
        qsize() can be used.

        To create code that needs to wait for all queued tasks to be
        completed, the preferred technique is to use the join() method.
        "#,
        ),
        "Queue.full" => Some(
            r#"Return True if the queue is full, False otherwise (not reliable!).

        This method is likely to be removed at some point.  Use qsize() >= n
        as a direct substitute, but be aware that either approach risks a race
        condition where a queue can shrink before the result of full() or
        qsize() can be used.
        "#,
        ),
        "Queue.put" => Some(
            r#"Put an item into the queue.

        If optional args 'block' is true and 'timeout' is None (the default),
        block if necessary until a free slot is available. If 'timeout' is
        a non-negative number, it blocks at most 'timeout' seconds and raises
        the Full exception if no free slot was available within that time.
        Otherwise ('block' is false), put an item on the queue if a free slot
        is immediately available, else raise the Full exception ('timeout'
        is ignored in that case).
        "#,
        ),
        "Queue.get" => Some(
            r#"Remove and return an item from the queue.

        If optional args 'block' is true and 'timeout' is None (the default),
        block if necessary until an item is available. If 'timeout' is
        a non-negative number, it blocks at most 'timeout' seconds and raises
        the Empty exception if no item was available within that time.
        Otherwise ('block' is false), return an item if one is immediately
        available, else raise the Empty exception ('timeout' is ignored
        in that case).
        "#,
        ),
        "Queue.put_nowait" => Some(
            r#"Put an item into the queue without blocking.

        Only enqueue the item if a free slot is immediately available.
        Otherwise raise the Full exception.
        "#,
        ),
        "Queue.get_nowait" => Some(
            r#"Remove and return an item from the queue without blocking.

        Only get an item if one is immediately available. Otherwise
        raise the Empty exception.
        "#,
        ),
        "Queue._init" => None,
        "Queue._qsize" => None,
        "Queue._put" => None,
        "Queue._get" => None,
        "PriorityQueue._init" => None,
        "PriorityQueue._qsize" => None,
        "PriorityQueue._put" => None,
        "PriorityQueue._get" => None,
        "LifoQueue._init" => None,
        "LifoQueue._qsize" => None,
        "LifoQueue._put" => None,
        "LifoQueue._get" => None,
        "_PySimpleQueue.__init__" => None,
        "_PySimpleQueue.put" => Some(
            r#"Put the item on the queue.

        The optional 'block' and 'timeout' arguments are ignored, as this method
        never blocks.  They are provided for compatibility with the Queue class.
        "#,
        ),
        "_PySimpleQueue.get" => Some(
            r#"Remove and return an item from the queue.

        If optional args 'block' is true and 'timeout' is None (the default),
        block if necessary until an item is available. If 'timeout' is
        a non-negative number, it blocks at most 'timeout' seconds and raises
        the Empty exception if no item was available within that time.
        Otherwise ('block' is false), return an item if one is immediately
        available, else raise the Empty exception ('timeout' is ignored
        in that case).
        "#,
        ),
        "_PySimpleQueue.put_nowait" => Some(
            r#"Put an item into the queue without blocking.

        This is exactly equivalent to `put(item, block=False)` and is only provided
        for compatibility with the Queue class.
        "#,
        ),
        "_PySimpleQueue.get_nowait" => Some(
            r#"Remove and return an item from the queue without blocking.

        Only get an item if one is immediately available. Otherwise
        raise the Empty exception.
        "#,
        ),
        "_PySimpleQueue.empty" => {
            Some(r#"Return True if the queue is empty, False otherwise (not reliable!)."#)
        }
        "_PySimpleQueue.qsize" => {
            Some(r#"Return the approximate size of the queue (not reliable!)."#)
        }
        _ => return None,
    })
}

/// The docstring of a native `_queue` callable, by registry name.
pub(crate) fn simple_callable_doc(registry_key: &str) -> Option<Option<&'static str>> {
    let name = registry_key.strip_prefix("_queue.")?;
    Some(match name {
        "SimpleQueue.put" => Some(
            r#"Put the item on the queue.

The optional 'block' and 'timeout' arguments are ignored, as this method
never blocks.  They are provided for compatibility with the Queue class."#,
        ),
        "SimpleQueue.put_nowait" => Some(
            r#"Put an item into the queue without blocking.

This is exactly equivalent to `put(item)` and is only provided
for compatibility with the Queue class."#,
        ),
        "SimpleQueue.get" => Some(
            r#"Remove and return an item from the queue.

If optional args 'block' is true and 'timeout' is None (the default),
block if necessary until an item is available. If 'timeout' is
a non-negative number, it blocks at most 'timeout' seconds and raises
the Empty exception if no item was available within that time.
Otherwise ('block' is false), return an item if one is immediately
available, else raise the Empty exception ('timeout' is ignored
in that case)."#,
        ),
        "SimpleQueue.get_nowait" => Some(
            r#"Remove and return an item from the queue without blocking.

Only get an item if one is immediately available. Otherwise
raise the Empty exception."#,
        ),
        "SimpleQueue.empty" => {
            Some(r#"Return True if the queue is empty, False otherwise (not reliable!)."#)
        }
        "SimpleQueue.qsize" => Some(r#"Return the approximate size of the queue (not reliable!)."#),
        _ => return None,
    })
}
