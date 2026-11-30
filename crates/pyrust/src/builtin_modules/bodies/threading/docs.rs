//! CPython 3.12.3's docstrings for `Lib/threading.py` and the `_thread`
//! callables it re-exports (generated from CPython itself).

pub(super) const MODULE_DOC: &str =
    r#"Thread module emulating a subset of Java's threading model."#;

pub(super) const PYRLOCK_DOC: &str = r#"This class implements reentrant lock objects.

    A reentrant lock must be released by the thread that acquired it. Once a
    thread has acquired a reentrant lock, the same thread may acquire it
    again without blocking; the thread must release it once for each time it
    has acquired it.

    "#;

pub(super) const CONDITION_DOC: &str = r#"Class that implements a condition variable.

    A condition variable allows one or more threads to wait until they are
    notified by another thread.

    If the lock argument is given and not None, it must be a Lock or RLock
    object, and it is used as the underlying lock. Otherwise, a new RLock object
    is created and used as the underlying lock.

    "#;

pub(super) const SEMAPHORE_DOC: &str = r#"This class implements semaphore objects.

    Semaphores manage a counter representing the number of release() calls minus
    the number of acquire() calls, plus an initial value. The acquire() method
    blocks if necessary until it can return without making the counter
    negative. If not given, value defaults to 1.

    "#;

pub(super) const BOUNDED_SEMAPHORE_DOC: &str = r#"Implements a bounded semaphore.

    A bounded semaphore checks to make sure its current value doesn't exceed its
    initial value. If it does, ValueError is raised. In most situations
    semaphores are used to guard resources with limited capacity.

    If the semaphore is released too many times it's a sign of a bug. If not
    given, value defaults to 1.

    Like regular semaphores, bounded semaphores manage a counter representing
    the number of release() calls minus the number of acquire() calls, plus an
    initial value. The acquire() method blocks if necessary until it can return
    without making the counter negative. If not given, value defaults to 1.

    "#;

pub(super) const EVENT_DOC: &str = r#"Class implementing event objects.

    Events manage a flag that can be set to true with the set() method and reset
    to false with the clear() method. The wait() method blocks until the flag is
    true.  The flag is initially false.

    "#;

pub(super) const BARRIER_DOC: &str = r#"Implements a Barrier.

    Useful for synchronizing a fixed number of threads at known synchronization
    points.  Threads block on 'wait()' and are simultaneously awoken once they
    have all made that call.

    "#;

pub(super) const THREAD_DOC: &str = r#"A class that represents a thread of control.

    This class can be safely subclassed in a limited fashion. There are two ways
    to specify the activity: by passing a callable object to the constructor, or
    by overriding the run() method in a subclass.

    "#;

pub(super) const TIMER_DOC: &str = r#"Call a function after a specified number of seconds:

            t = Timer(30.0, f, args=None, kwargs=None)
            t.start()
            t.cancel()     # stop the timer's action if it's still waiting

    "#;

pub(super) const LOCK_DOC: &str = r#"A lock object is a synchronization primitive.  To create a lock,
call threading.Lock().  Methods are:

acquire() -- lock the lock, possibly blocking until it can be obtained
release() -- unlock of the lock
locked() -- test whether the lock is currently locked

A lock is not owned by the thread that locked it; another thread may
unlock it.  A thread attempting to lock a lock that it has already locked
will block until another thread unlocks it.  Deadlocks may ensue."#;

pub(super) const LOCAL_DOC: &str = r#"Thread-local data"#;

pub(super) const EXCEPTHOOK_ARGS_DOC: &str = r#"ExceptHookArgs

Type used to pass arguments to threading.excepthook."#;

/// The docstring of a native `threading` callable, by registry name
/// (`Some(None)`: registered, without a docstring).
pub(super) fn callable_doc(registry_key: &str) -> Option<Option<&'static str>> {
    let name = registry_key.strip_prefix("threading.")?;
    Some(match name {
        "Barrier.__init__" => Some(
            r#"Create a barrier, initialised to 'parties' threads.

        'action' is a callable which, when supplied, will be called by one of
        the threads after they have all entered the barrier and just prior to
        releasing them all. If a 'timeout' is provided, it is used as the
        default for all subsequent 'wait()' calls.

        "#,
        ),
        "Barrier.__repr__" => None,
        "Barrier._break" => None,
        "Barrier._enter" => None,
        "Barrier._exit" => None,
        "Barrier._release" => None,
        "Barrier._wait" => None,
        "Barrier.abort" => Some(
            r#"Place the barrier into a 'broken' state.

        Useful in case of error.  Any currently waiting threads and threads
        attempting to 'wait()' will have BrokenBarrierError raised.

        "#,
        ),
        "Barrier.broken.__get__" => Some(r#"Return True if the barrier is in a broken state."#),
        "Barrier.n_waiting.__get__" => {
            Some(r#"Return the number of threads currently waiting at the barrier."#)
        }
        "Barrier.parties.__get__" => {
            Some(r#"Return the number of threads required to trip the barrier."#)
        }
        "Barrier.reset" => Some(
            r#"Reset the barrier to the initial state.

        Any threads currently waiting will get the BrokenBarrier exception
        raised.

        "#,
        ),
        "Barrier.wait" => Some(
            r#"Wait for the barrier.

        When the specified number of threads have started waiting, they are all
        simultaneously awoken. If an 'action' was provided for the barrier, one
        of the threads will have executed that callback prior to returning.
        Returns an individual index number from 0 to 'parties-1'.

        "#,
        ),
        "BoundedSemaphore.__init__" => None,
        "BoundedSemaphore.__repr__" => None,
        "BoundedSemaphore.release" => Some(
            r#"Release a semaphore, incrementing the internal counter by one or more.

        When the counter is zero on entry and another thread is waiting for it
        to become larger than zero again, wake up that thread.

        If the number of releases exceeds the number of acquires,
        raise a ValueError.

        "#,
        ),
        "Condition.__enter__" => None,
        "Condition.__exit__" => None,
        "Condition.__init__" => None,
        "Condition.__repr__" => None,
        "Condition._acquire_restore" => None,
        "Condition._at_fork_reinit" => None,
        "Condition._is_owned" => None,
        "Condition._release_save" => None,
        "Condition.notify" => Some(
            r#"Wake up one or more threads waiting on this condition, if any.

        If the calling thread has not acquired the lock when this method is
        called, a RuntimeError is raised.

        This method wakes up at most n of the threads waiting for the condition
        variable; it is a no-op if no threads are waiting.

        "#,
        ),
        "Condition.notifyAll" => Some(
            r#"Wake up all threads waiting on this condition.

        This method is deprecated, use notify_all() instead.

        "#,
        ),
        "Condition.notify_all" => Some(
            r#"Wake up all threads waiting on this condition.

        If the calling thread has not acquired the lock when this method
        is called, a RuntimeError is raised.

        "#,
        ),
        "Condition.wait" => Some(
            r#"Wait until notified or until a timeout occurs.

        If the calling thread has not acquired the lock when this method is
        called, a RuntimeError is raised.

        This method releases the underlying lock, and then blocks until it is
        awakened by a notify() or notify_all() call for the same condition
        variable in another thread, or until the optional timeout occurs. Once
        awakened or timed out, it re-acquires the lock and returns.

        When the timeout argument is present and not None, it should be a
        floating point number specifying a timeout for the operation in seconds
        (or fractions thereof).

        When the underlying lock is an RLock, it is not released using its
        release() method, since this may not actually unlock the lock when it
        was acquired multiple times recursively. Instead, an internal interface
        of the RLock class is used, which really unlocks it even when it has
        been recursively acquired several times. Another internal interface is
        then used to restore the recursion level when the lock is reacquired.

        "#,
        ),
        "Condition.wait_for" => Some(
            r#"Wait until a condition evaluates to True.

        predicate should be a callable which result will be interpreted as a
        boolean value.  A timeout may be provided giving the maximum time to
        wait.

        "#,
        ),
        "Event.__init__" => None,
        "Event.__repr__" => None,
        "Event._at_fork_reinit" => None,
        "Event.clear" => Some(
            r#"Reset the internal flag to false.

        Subsequently, threads calling wait() will block until set() is called to
        set the internal flag to true again.

        "#,
        ),
        "Event.isSet" => Some(
            r#"Return true if and only if the internal flag is true.

        This method is deprecated, use is_set() instead.

        "#,
        ),
        "Event.is_set" => Some(r#"Return true if and only if the internal flag is true."#),
        "Event.set" => Some(
            r#"Set the internal flag to true.

        All threads waiting for it to become true are awakened. Threads
        that call wait() once the flag is true will not block at all.

        "#,
        ),
        "Event.wait" => Some(
            r#"Block until the internal flag is true.

        If the internal flag is true on entry, return immediately. Otherwise,
        block until another thread calls set() to set the flag to true, or until
        the optional timeout occurs.

        When the timeout argument is present and not None, it should be a
        floating point number specifying a timeout for the operation in seconds
        (or fractions thereof).

        This method returns the internal flag on exit, so it will always return
        True except if a timeout is given and the operation times out.

        "#,
        ),
        "RLock" => Some(
            r#"Factory function that returns a new reentrant lock.

    A reentrant lock must be released by the thread that acquired it. Once a
    thread has acquired a reentrant lock, the same thread may acquire it again
    without blocking; the thread must release it once for each time it has
    acquired it.

    "#,
        ),
        "Semaphore.__enter__" => Some(
            r#"Acquire a semaphore, decrementing the internal counter by one.

        When invoked without arguments: if the internal counter is larger than
        zero on entry, decrement it by one and return immediately. If it is zero
        on entry, block, waiting until some other thread has called release() to
        make it larger than zero. This is done with proper interlocking so that
        if multiple acquire() calls are blocked, release() will wake exactly one
        of them up. The implementation may pick one at random, so the order in
        which blocked threads are awakened should not be relied on. There is no
        return value in this case.

        When invoked with blocking set to true, do the same thing as when called
        without arguments, and return true.

        When invoked with blocking set to false, do not block. If a call without
        an argument would block, return false immediately; otherwise, do the
        same thing as when called without arguments, and return true.

        When invoked with a timeout other than None, it will block for at
        most timeout seconds.  If acquire does not complete successfully in
        that interval, return false.  Return true otherwise.

        "#,
        ),
        "Semaphore.__exit__" => None,
        "Semaphore.__init__" => None,
        "Semaphore.__repr__" => None,
        "Semaphore.acquire" => Some(
            r#"Acquire a semaphore, decrementing the internal counter by one.

        When invoked without arguments: if the internal counter is larger than
        zero on entry, decrement it by one and return immediately. If it is zero
        on entry, block, waiting until some other thread has called release() to
        make it larger than zero. This is done with proper interlocking so that
        if multiple acquire() calls are blocked, release() will wake exactly one
        of them up. The implementation may pick one at random, so the order in
        which blocked threads are awakened should not be relied on. There is no
        return value in this case.

        When invoked with blocking set to true, do the same thing as when called
        without arguments, and return true.

        When invoked with blocking set to false, do not block. If a call without
        an argument would block, return false immediately; otherwise, do the
        same thing as when called without arguments, and return true.

        When invoked with a timeout other than None, it will block for at
        most timeout seconds.  If acquire does not complete successfully in
        that interval, return false.  Return true otherwise.

        "#,
        ),
        "Semaphore.release" => Some(
            r#"Release a semaphore, incrementing the internal counter by one or more.

        When the counter is zero on entry and another thread is waiting for it
        to become larger than zero again, wake up that thread.

        "#,
        ),
        "Thread.__init__" => Some(
            r#"This constructor should always be called with keyword arguments. Arguments are:

        *group* should be None; reserved for future extension when a ThreadGroup
        class is implemented.

        *target* is the callable object to be invoked by the run()
        method. Defaults to None, meaning nothing is called.

        *name* is the thread name. By default, a unique name is constructed of
        the form "Thread-N" where N is a small decimal number.

        *args* is a list or tuple of arguments for the target invocation. Defaults to ().

        *kwargs* is a dictionary of keyword arguments for the target
        invocation. Defaults to {}.

        If a subclass overrides the constructor, it must make sure to invoke
        the base class constructor (Thread.__init__()) before doing anything
        else to the thread.

        "#,
        ),
        "Thread.__repr__" => None,
        "Thread._bootstrap" => None,
        "Thread._bootstrap_inner" => None,
        "Thread._delete" => {
            Some(r#"Remove current thread from the dict of currently running threads."#)
        }
        "Thread._reset_internal_locks" => None,
        "Thread._set_ident" => None,
        "Thread._set_native_id" => None,
        "Thread._set_tstate_lock" => Some(
            r#"
        Set a lock object which will be released by the interpreter when
        the underlying thread state (see pystate.h) gets deleted.
        "#,
        ),
        "Thread._stop" => None,
        "Thread._wait_for_tstate_lock" => None,
        "Thread.daemon.__get__" => Some(
            r#"A boolean value indicating whether this thread is a daemon thread.

        This must be set before start() is called, otherwise RuntimeError is
        raised. Its initial value is inherited from the creating thread; the
        main thread is not a daemon thread and therefore all threads created in
        the main thread default to daemon = False.

        The entire Python program exits when only daemon threads are left.

        "#,
        ),
        "Thread.daemon.__set__" => None,
        "Thread.getName" => Some(
            r#"Return a string used for identification purposes only.

        This method is deprecated, use the name attribute instead.

        "#,
        ),
        "Thread.ident.__get__" => Some(
            r#"Thread identifier of this thread or None if it has not been started.

        This is a nonzero integer. See the get_ident() function. Thread
        identifiers may be recycled when a thread exits and another thread is
        created. The identifier is available even after the thread has exited.

        "#,
        ),
        "Thread.isDaemon" => Some(
            r#"Return whether this thread is a daemon.

        This method is deprecated, use the daemon attribute instead.

        "#,
        ),
        "Thread.is_alive" => Some(
            r#"Return whether the thread is alive.

        This method returns True just before the run() method starts until just
        after the run() method terminates. See also the module function
        enumerate().

        "#,
        ),
        "Thread.join" => Some(
            r#"Wait until the thread terminates.

        This blocks the calling thread until the thread whose join() method is
        called terminates -- either normally or through an unhandled exception
        or until the optional timeout occurs.

        When the timeout argument is present and not None, it should be a
        floating point number specifying a timeout for the operation in seconds
        (or fractions thereof). As join() always returns None, you must call
        is_alive() after join() to decide whether a timeout happened -- if the
        thread is still alive, the join() call timed out.

        When the timeout argument is not present or None, the operation will
        block until the thread terminates.

        A thread can be join()ed many times.

        join() raises a RuntimeError if an attempt is made to join the current
        thread as that would cause a deadlock. It is also an error to join() a
        thread before it has been started and attempts to do so raises the same
        exception.

        "#,
        ),
        "Thread.name.__get__" => Some(
            r#"A string used for identification purposes only.

        It has no semantics. Multiple threads may be given the same name. The
        initial name is set by the constructor.

        "#,
        ),
        "Thread.name.__set__" => None,
        "Thread.native_id.__get__" => Some(
            r#"Native integral thread ID of this thread, or None if it has not been started.

            This is a non-negative integer. See the get_native_id() function.
            This represents the Thread ID as reported by the kernel.

            "#,
        ),
        "Thread.run" => Some(
            r#"Method representing the thread's activity.

        You may override this method in a subclass. The standard run() method
        invokes the callable object passed to the object's constructor as the
        target argument, if any, with sequential and keyword arguments taken
        from the args and kwargs arguments, respectively.

        "#,
        ),
        "Thread.setDaemon" => Some(
            r#"Set whether this thread is a daemon.

        This method is deprecated, use the .daemon property instead.

        "#,
        ),
        "Thread.setName" => Some(
            r#"Set the name string for this thread.

        This method is deprecated, use the name attribute instead.

        "#,
        ),
        "Thread.start" => Some(
            r#"Start the thread's activity.

        It must be called at most once per thread object. It arranges for the
        object's run() method to be invoked in a separate thread of control.

        This method will raise a RuntimeError if called more than once on the
        same thread object.

        "#,
        ),
        "Timer.__init__" => None,
        "Timer.cancel" => Some(r#"Stop the timer if it hasn't finished yet."#),
        "Timer.run" => None,
        "_BarrierPredicate.__call__" => None,
        "_CRLock.__enter__" => Some(
            r#"acquire(blocking=True) -> bool

Lock the lock.  `blocking` indicates whether we should wait
for the lock to be available or not.  If `blocking` is False
and another thread holds the lock, the method will return False
immediately.  If `blocking` is True and another thread holds
the lock, the method will wait for the lock to be released,
take it and then return True.
(note: the blocking operation is interruptible.)

In all other cases, the method will return True immediately.
Precisely, if the current thread already holds the lock, its
internal counter is simply incremented. If nobody holds the lock,
the lock is taken and its internal counter initialized to 1."#,
        ),
        "_CRLock.__exit__" => Some(
            r#"release()

Release the lock, allowing another thread that is blocked waiting for
the lock to acquire the lock.  The lock must be in the locked state,
and must be locked by the same thread that unlocks it; otherwise a
`RuntimeError` is raised.

Do note that if the lock was acquire()d several times in a row by the
current thread, release() needs to be called as many times for the lock
to be available for other threads."#,
        ),
        "_CRLock.__new__" => {
            Some(r#"Create and return a new object.  See help(type) for accurate signature."#)
        }
        "_CRLock.__repr__" => Some(r#"Return repr(self)."#),
        "_CRLock._acquire_restore" => Some(
            r#"_acquire_restore(state) -> None

For internal use by `threading.Condition`."#,
        ),
        "_CRLock._at_fork_reinit" => None,
        "_CRLock._is_owned" => Some(
            r#"_is_owned() -> bool

For internal use by `threading.Condition`."#,
        ),
        "_CRLock._recursion_count" => Some(
            r#"_recursion_count() -> int

For internal use by reentrancy checks."#,
        ),
        "_CRLock._release_save" => Some(
            r#"_release_save() -> tuple

For internal use by `threading.Condition`."#,
        ),
        "_CRLock.acquire" => Some(
            r#"acquire(blocking=True) -> bool

Lock the lock.  `blocking` indicates whether we should wait
for the lock to be available or not.  If `blocking` is False
and another thread holds the lock, the method will return False
immediately.  If `blocking` is True and another thread holds
the lock, the method will wait for the lock to be released,
take it and then return True.
(note: the blocking operation is interruptible.)

In all other cases, the method will return True immediately.
Precisely, if the current thread already holds the lock, its
internal counter is simply incremented. If nobody holds the lock,
the lock is taken and its internal counter initialized to 1."#,
        ),
        "_CRLock.release" => Some(
            r#"release()

Release the lock, allowing another thread that is blocked waiting for
the lock to acquire the lock.  The lock must be in the locked state,
and must be locked by the same thread that unlocks it; otherwise a
`RuntimeError` is raised.

Do note that if the lock was acquire()d several times in a row by the
current thread, release() needs to be called as many times for the lock
to be available for other threads."#,
        ),
        "_DummyThread.__init__" => None,
        "_DummyThread._stop" => None,
        "_DummyThread.is_alive" => None,
        "_DummyThread.join" => None,
        "_InvokeExcepthook.__call__" => None,
        "_MainThread.__init__" => None,
        "_RLock.__enter__" => Some(
            r#"Acquire a lock, blocking or non-blocking.

        When invoked without arguments: if this thread already owns the lock,
        increment the recursion level by one, and return immediately. Otherwise,
        if another thread owns the lock, block until the lock is unlocked. Once
        the lock is unlocked (not owned by any thread), then grab ownership, set
        the recursion level to one, and return. If more than one thread is
        blocked waiting until the lock is unlocked, only one at a time will be
        able to grab ownership of the lock. There is no return value in this
        case.

        When invoked with the blocking argument set to true, do the same thing
        as when called without arguments, and return true.

        When invoked with the blocking argument set to false, do not block. If a
        call without an argument would block, return false immediately;
        otherwise, do the same thing as when called without arguments, and
        return true.

        When invoked with the floating-point timeout argument set to a positive
        value, block for at most the number of seconds specified by timeout
        and as long as the lock cannot be acquired.  Return true if the lock has
        been acquired, false if the timeout has elapsed.

        "#,
        ),
        "_RLock.__exit__" => None,
        "_RLock.__init__" => None,
        "_RLock.__repr__" => None,
        "_RLock._acquire_restore" => None,
        "_RLock._at_fork_reinit" => None,
        "_RLock._is_owned" => None,
        "_RLock._recursion_count" => None,
        "_RLock._release_save" => None,
        "_RLock.acquire" => Some(
            r#"Acquire a lock, blocking or non-blocking.

        When invoked without arguments: if this thread already owns the lock,
        increment the recursion level by one, and return immediately. Otherwise,
        if another thread owns the lock, block until the lock is unlocked. Once
        the lock is unlocked (not owned by any thread), then grab ownership, set
        the recursion level to one, and return. If more than one thread is
        blocked waiting until the lock is unlocked, only one at a time will be
        able to grab ownership of the lock. There is no return value in this
        case.

        When invoked with the blocking argument set to true, do the same thing
        as when called without arguments, and return true.

        When invoked with the blocking argument set to false, do not block. If a
        call without an argument would block, return false immediately;
        otherwise, do the same thing as when called without arguments, and
        return true.

        When invoked with the floating-point timeout argument set to a positive
        value, block for at most the number of seconds specified by timeout
        and as long as the lock cannot be acquired.  Return true if the lock has
        been acquired, false if the timeout has elapsed.

        "#,
        ),
        "_RLock.release" => Some(
            r#"Release a lock, decrementing the recursion level.

        If after the decrement it is zero, reset the lock to unlocked (not owned
        by any thread), and if any other threads are blocked waiting for the
        lock to become unlocked, allow exactly one of them to proceed. If after
        the decrement the recursion level is still nonzero, the lock remains
        locked and owned by the calling thread.

        Only call this method when the calling thread owns the lock. A
        RuntimeError is raised if this method is called when the lock is
        unlocked.

        There is no return value.

        "#,
        ),
        "_RawThreadBootstrap.__call__" => None,
        "_ThreadBootstrap.__call__" => None,
        "__getattr__" => None,
        "_after_fork" => Some(
            r#"
    Cleanup threading module state that should not exist after a fork.
    "#,
        ),
        "_counter" => None,
        "_enumerate" => None,
        "_excepthook" => Some(
            r#"excepthook(exc_type, exc_value, exc_traceback, thread)

Handle uncaught Thread.run() exception."#,
        ),
        "_is_main_interpreter" => Some(
            r#"_is_main_interpreter()

Return True if the current interpreter is the main Python interpreter."#,
        ),
        "_maintain_shutdown_locks" => Some(
            r#"
    Drop any shutdown locks that don't correspond to running threads anymore.

    Calling this from time to time avoids an ever-growing _shutdown_locks
    set when Thread objects are not joined explicitly. See bpo-37788.

    This must be called with _shutdown_locks_lock acquired.
    "#,
        ),
        "_make_invoke_excepthook" => None,
        "_newname" => None,
        "_register_atexit" => Some(
            r#"CPython internal: register *func* to be called before joining threads.

    The registered *func* is called with its arguments just before all
    non-daemon threads are joined in `_shutdown()`. It provides a similar
    purpose to `atexit.register()`, but its functions are called prior to
    threading shutdown instead of interpreter shutdown.

    For similarity to atexit, the registered functions are called in reverse.
    "#,
        ),
        "_set_sentinel" => Some(
            r#"_set_sentinel() -> lock

Set a sentinel lock that will be released when the current thread
state is finalized (after it is untied from the interpreter).

This is a private API for the threading module."#,
        ),
        "_shutdown" => Some(
            r#"
    Wait until the Python thread state of all non-daemon threads get deleted.
    "#,
        ),
        "activeCount" => Some(
            r#"Return the number of Thread objects currently alive.

    This function is deprecated, use active_count() instead.

    "#,
        ),
        "active_count" => Some(
            r#"Return the number of Thread objects currently alive.

    The returned count is equal to the length of the list returned by
    enumerate().

    "#,
        ),
        "allocate_lock" => Some(
            r#"allocate_lock() -> lock object
(allocate() is an obsolete synonym)

Create a new lock object. See help(type(threading.Lock())) for
information about locks."#,
        ),
        "currentThread" => Some(
            r#"Return the current Thread object, corresponding to the caller's thread of control.

    This function is deprecated, use current_thread() instead.

    "#,
        ),
        "current_thread" => Some(
            r#"Return the current Thread object, corresponding to the caller's thread of control.

    If the caller's thread of control was not created through the threading
    module, a dummy thread object with limited functionality is returned.

    "#,
        ),
        "daemon_threads_allowed" => Some(
            r#"daemon_threads_allowed()

Return True if daemon threads are allowed in the current interpreter,
and False otherwise.
"#,
        ),
        "enumerate" => Some(
            r#"Return a list of all Thread objects currently alive.

    The list includes daemonic threads, dummy thread objects created by
    current_thread(), and the main thread. It excludes terminated threads and
    threads that have not yet been started.

    "#,
        ),
        "get_ident" => Some(
            r#"get_ident() -> integer

Return a non-zero integer that uniquely identifies the current thread
amongst other threads that exist simultaneously.
This may be used to identify per-thread resources.
Even though on some platforms threads identities may appear to be
allocated consecutive numbers starting at 1, this behavior should not
be relied upon, and the number should be seen purely as a magic cookie.
A thread's identity may be reused for another thread after it exits."#,
        ),
        "get_native_id" => Some(
            r#"get_native_id() -> integer

Return a non-negative integer identifying the thread as reported
by the OS (kernel). This may be used to uniquely identify a
particular thread within a system."#,
        ),
        "getprofile" => Some(r#"Get the profiler function as set by threading.setprofile()."#),
        "gettrace" => Some(r#"Get the trace function as set by threading.settrace()."#),
        "local.__delattr__" => Some(r#"Implement delattr(self, name)."#),
        "local.__dir__" => Some(r#"Default dir() implementation."#),
        "local.__getattribute__" => Some(r#"Return getattr(self, name)."#),
        "local.__new__" => {
            Some(r#"Create and return a new object.  See help(type) for accurate signature."#)
        }
        "local.__setattr__" => Some(r#"Implement setattr(self, name, value)."#),
        "lock.__enter__" => Some(
            r#"acquire(blocking=True, timeout=-1) -> bool
(acquire_lock() is an obsolete synonym)

Lock the lock.  Without argument, this blocks if the lock is already
locked (even by the same thread), waiting for another thread to release
the lock, and return True once the lock is acquired.
With an argument, this will only block if the argument is true,
and the return value reflects whether the lock is acquired.
The blocking operation is interruptible."#,
        ),
        "lock.__exit__" => Some(
            r#"release()
(release_lock() is an obsolete synonym)

Release the lock, allowing another thread that is blocked waiting for
the lock to acquire the lock.  The lock must be in the locked state,
but it needn't be locked by the same thread that unlocks it."#,
        ),
        "lock.__new__" => {
            Some(r#"Create and return a new object.  See help(type) for accurate signature."#)
        }
        "lock.__repr__" => Some(r#"Return repr(self)."#),
        "lock._at_fork_reinit" => None,
        "lock.acquire" => Some(
            r#"acquire(blocking=True, timeout=-1) -> bool
(acquire_lock() is an obsolete synonym)

Lock the lock.  Without argument, this blocks if the lock is already
locked (even by the same thread), waiting for another thread to release
the lock, and return True once the lock is acquired.
With an argument, this will only block if the argument is true,
and the return value reflects whether the lock is acquired.
The blocking operation is interruptible."#,
        ),
        "lock.acquire_lock" => Some(
            r#"acquire(blocking=True, timeout=-1) -> bool
(acquire_lock() is an obsolete synonym)

Lock the lock.  Without argument, this blocks if the lock is already
locked (even by the same thread), waiting for another thread to release
the lock, and return True once the lock is acquired.
With an argument, this will only block if the argument is true,
and the return value reflects whether the lock is acquired.
The blocking operation is interruptible."#,
        ),
        "lock.locked" => Some(
            r#"locked() -> bool
(locked_lock() is an obsolete synonym)

Return whether the lock is in the locked state."#,
        ),
        "lock.locked_lock" => Some(
            r#"locked() -> bool
(locked_lock() is an obsolete synonym)

Return whether the lock is in the locked state."#,
        ),
        "lock.release" => Some(
            r#"release()
(release_lock() is an obsolete synonym)

Release the lock, allowing another thread that is blocked waiting for
the lock to acquire the lock.  The lock must be in the locked state,
but it needn't be locked by the same thread that unlocks it."#,
        ),
        "lock.release_lock" => Some(
            r#"release()
(release_lock() is an obsolete synonym)

Release the lock, allowing another thread that is blocked waiting for
the lock to acquire the lock.  The lock must be in the locked state,
but it needn't be locked by the same thread that unlocks it."#,
        ),
        "main_thread" => Some(
            r#"Return the main thread object.

    In normal conditions, the main thread is the thread from which the
    Python interpreter was started.
    "#,
        ),
        "setprofile" => Some(
            r#"Set a profile function for all threads started from the threading module.

    The func will be passed to sys.setprofile() for each thread, before its
    run() method is called.
    "#,
        ),
        "setprofile_all_threads" => Some(
            r#"Set a profile function for all threads started from the threading module
    and all Python threads that are currently executing.

    The func will be passed to sys.setprofile() for each thread, before its
    run() method is called.
    "#,
        ),
        "settrace" => Some(
            r#"Set a trace function for all threads started from the threading module.

    The func will be passed to sys.settrace() for each thread, before its run()
    method is called.
    "#,
        ),
        "settrace_all_threads" => Some(
            r#"Set a trace function for all threads started from the threading module
    and all Python threads that are currently executing.

    The func will be passed to sys.settrace() for each thread, before its run()
    method is called.
    "#,
        ),
        "stack_size" => Some(
            r#"stack_size([size]) -> size

Return the thread stack size used when creating new threads.  The
optional size argument specifies the stack size (in bytes) to be used
for subsequently created threads, and must be 0 (use platform or
configured default) or a positive integer value of at least 32,768 (32k).
If changing the thread stack size is unsupported, a ThreadError
exception is raised.  If the specified size is invalid, a ValueError
exception is raised, and the stack size is unmodified.  32k bytes
 currently the minimum supported stack size value to guarantee
sufficient stack space for the interpreter itself.

Note that some platforms may have particular restrictions on values for
the stack size, such as requiring a minimum stack size larger than 32 KiB or
requiring allocation in multiples of the system memory page size
- platform documentation should be referred to for more information
(4 KiB pages are common; using multiples of 4096 for the stack size is
the suggested approach in the absence of more specific information)."#,
        ),
        "start_new_thread" => Some(
            r#"start_new_thread(function, args[, kwargs])
(start_new() is an obsolete synonym)

Start a new thread and return its identifier.  The thread will call the
function with positional arguments from the tuple args and keyword arguments
taken from the optional dictionary kwargs.  The thread exits when the
function returns; the return value is ignored.  The thread will also exit
when the function raises an unhandled exception; a stack trace will be
printed unless the exception is SystemExit.
"#,
        ),
        _ => return None,
    })
}
