// ─────────────────────────────────────────────────────────────────────────────
// `__del__` finalizer support — deferred finalizer queue (issue #3341).
//
// Design invariants:
// 1. Zero cost until a class defines `__del__`: the `Drop` hooks test the same
//    word as the weakref gate (`FINALIZERS_ARMED_BIT` in `LIVE_WEAKREF_COUNT`).
// 2. `Drop` never runs Python code. A dying instance whose class defines
//    `__del__` is kept alive and pushed on `PENDING_FINALIZERS`; the
//    interpreter runs the queue at its next safepoint, where no Rust borrow
//    is held.
// 3. PEP 442: `InstanceAttrs::is_finalized` is set when an instance is queued,
//    so `__del__` runs at most once even if it resurrects the instance.
// 4. `LIVE_FINALIZABLE` counts constructed instances that still await their
//    `__del__`, so the interpreter polls per instruction only while there is
//    something that could become due. It is a pacing hint, not an invariant:
//    an instance made outside the counted constructor path is still finalized,
//    just at a coarser safepoint.
// ─────────────────────────────────────────────────────────────────────────────

crate::gil_local! {
    static LIVE_FINALIZABLE: Cell<usize> = const { Cell::new(0) };
    static PENDING_FINALIZERS: RefCell<Vec<Value>> = const { RefCell::new(Vec::new()) };
    /// 2-entry cache for [`is_exact_memory_stream_without_finalizer`]
    /// (`_io.BytesIO` and `_io.StringIO`), keyed by
    /// `(class_ptr, mutation_version, class_epoch)`. Kept separate from
    /// `PyClass::del_slot_cache` so `resolve_del_slot` still observes
    /// `IOBase.__del__` when a user defines `class Sub(io.BytesIO)` and needs
    /// `arm_finalizers_for_inherited_del` to arm finalizers (#4130).
    static MEMORY_STREAM_NO_FINALIZER_CACHE: Cell<[(usize, u64, u64, bool); 2]> =
        const { Cell::new([(0, u64::MAX, u64::MAX, false); 2]) };
}

// Thread-local justification:
// (a) Why `thread_local!`: Single-word handoff between
//     `queue_finalizer_for_last_ref` (invoked by `notify_opaque_slot_dropping`
//     just before `drop_in_place`) and `instance_dropping` (invoked immediately
//     inside `drop_in_place` on the same OS thread with no GIL release or
//     Python code in between). Storing the `PyInstance` address here lets
//     `instance_dropping` skip repeating `class_has_finalizer`,
//     `finalizers_armed`, and `has_live_weakrefs` when the dying instance has
//     neither `__del__` nor any weak references.
// (b) Multi-interpreter / multi-threaded impact: Strictly scoped to the
//     synchronous drop sequence on the current OS thread; cleared on read via
//     `Cell::replace(0)` and only populated when `Rc::strong_count == 1` and
//     `Rc::weak_count == 0`, so no cross-thread or ABA aliasing can occur.
thread_local! {
    static LAST_SKIPPED_INSTANCE: Cell<usize> = const { Cell::new(0) };
}

/// Start offering dying instances to the finalizer queue. Called when a class
/// gains a `__del__` attribute; stays on until [`disarm_finalizers`].
pub fn arm_finalizers() {
    let _ = LIVE_WEAKREF_COUNT.try_with(|c| c.set(c.get() | FINALIZERS_ARMED_BIT));
}

/// Stop queueing finalizers (interpreter shutdown): instances that die from
/// here on are simply freed.
pub fn disarm_finalizers() {
    let _ = LIVE_WEAKREF_COUNT.try_with(|c| c.set(c.get() & !FINALIZERS_ARMED_BIT));
}

/// Whether any class has defined `__del__` on the current interpreter.
#[inline(always)]
pub fn finalizers_armed() -> bool {
    LIVE_WEAKREF_COUNT.try_with(Cell::get).unwrap_or(0) & FINALIZERS_ARMED_BIT != 0
}

/// Record that an instance of a class defining `__del__` was constructed.
pub fn note_finalizable_instance() {
    let _ = LIVE_FINALIZABLE.try_with(|c| c.set(c.get().saturating_add(1)));
}

/// Give back one count taken by [`note_finalizable_instance`] for an object
/// that died without passing through the instance finalizer queue: a Python
/// generator frame whose code can run cleanup on `close()` (issue #3739).
pub fn release_finalizable_instance() {
    let _ = LIVE_FINALIZABLE.try_with(|c| c.set(c.get().saturating_sub(1)));
}

/// Queue an object the interpreter must finalize at its next safepoint,
/// outside the `__del__` protocol: a suspended generator whose last reference
/// went away is closed there (issue #3739). The caller marks the object as
/// finalized first, so dropping it here (thread teardown, or a queue borrowed
/// re-entrantly) frees it without queueing it again.
pub fn queue_object_finalizer(object: Value) {
    let _ = PENDING_FINALIZERS.try_with(|q| {
        if let Ok(mut q) = q.try_borrow_mut() {
            q.push(object);
            if let Some(tls) = crate::gil_tls::try_active_tls() {
                tls.pending_hook_work
                    .raise(crate::gil_tls::PendingHookWork::FINALIZERS);
            }
        }
    });
}

/// Constructed instances of `__del__` classes not yet queued for it.
#[inline]
pub fn live_finalizable_instances() -> usize {
    LIVE_FINALIZABLE.try_with(Cell::get).unwrap_or(0)
}

/// Fast check: whether instances are waiting for their `__del__` call.
#[inline(always)]
pub fn has_pending_finalizers() -> bool {
    crate::gil_tls::try_active_tls().is_some_and(|tls| {
        tls.pending_hook_work
            .has(crate::gil_tls::PendingHookWork::FINALIZERS)
    })
}

/// Fast check: whether a weakref callback or a __del__ call is waiting to run,
/// or an automatic cyclic collection is due (U14e). One TLS pointer load and
/// one byte load: cheap enough for the VM loop's inline safepoint gate (#3380).
#[inline(always)]
pub fn has_pending_hook_work() -> bool {
    crate::gil_tls::peek_pending_hook_work()
}

/// Take every instance waiting for its `__del__` call, oldest first.
#[cold]
#[inline(never)]
pub fn take_pending_finalizers() -> Vec<Value> {
    crate::gil_tls::active_tls()
        .pending_hook_work
        .take(crate::gil_tls::PendingHookWork::FINALIZERS);
    PENDING_FINALIZERS.with(|q| std::mem::take(&mut *q.borrow_mut()))
}

/// Whether `class` is exact `_io.BytesIO` or `_io.StringIO` whose effective
/// `__del__` is solely the unmodified built-in `io.IOBase.__del__` (which is a
/// no-op on dealloc for exact memory streams, matching CPython's `tp_dealloc`,
/// while explicit `stream.__del__()` and subclasses still run `IOBase.__del__`,
/// #4130).
#[inline]
pub fn is_exact_memory_stream_without_finalizer(class: &Rc<RefCell<PyClass>>) -> bool {
    let Ok(borrowed) = class.try_borrow() else {
        return false;
    };
    is_exact_memory_stream_without_finalizer_borrowed(class, &borrowed)
}

#[inline]
fn is_exact_memory_stream_without_finalizer_borrowed(
    class: &Rc<RefCell<PyClass>>,
    borrowed: &PyClass,
) -> bool {
    let Some(error_name) = borrowed.error_name else {
        return false;
    };
    let slot = match error_name {
        "_io.BytesIO" => 0,
        "_io.StringIO" => 1,
        _ => return false,
    };
    let ptr = Rc::as_ptr(class) as usize;
    let version = borrowed.mutation_version.get();
    if let Some(tls) = crate::gil_tls::peek_active_tls() {
        let epoch = tls.class_mutation_epoch.get();
        if let Ok(entries) = MEMORY_STREAM_NO_FINALIZER_CACHE.try_with(Cell::get) {
            let (c_ptr, c_ver, c_epoch, skip) = entries[slot];
            if c_ptr == ptr && c_ver == version && c_epoch == epoch && version != u64::MAX {
                return skip;
            }
        }
    }
    is_exact_memory_stream_without_finalizer_slow(borrowed, slot, ptr, version)
}

#[cold]
#[inline(never)]
fn is_exact_memory_stream_without_finalizer_slow(
    borrowed: &PyClass,
    slot: usize,
    ptr: usize,
    version: u64,
) -> bool {
    let skip = if borrowed.attrs.contains_key("__del__") || !borrowed.extra_bases.is_empty() {
        false
    } else {
        let mut cur = borrowed.base.clone();
        let mut ok = true;
        while let Some(base_rc) = cur {
            let Ok(base) = base_rc.try_borrow() else {
                ok = false;
                break;
            };
            if !base.extra_bases.is_empty() {
                ok = false;
                break;
            }
            if let Some(del_val) = base.attrs.get("__del__") {
                ok = matches!(
                    del_val.kind(),
                    ValueKind::BuiltinFunction("io.IOBase.__del__")
                );
                break;
            }
            cur = base.base.clone();
        }
        ok
    };
    if let Some((version, epoch)) = crate::class_cache_stamp(version) {
        let _ = MEMORY_STREAM_NO_FINALIZER_CACHE.try_with(|cache| {
            let mut entries = cache.get();
            entries[slot] = (ptr, version, epoch, skip);
            cache.set(entries);
        });
    }
    skip
}

/// Whether `class` or one of its bases defines `__del__`, memoized in
/// `PyClass::del_slot_cache`. A class that is mutably borrowed right now is
/// reported as having none: the instance is then freed without finalization
/// rather than risking a borrow panic inside `Drop`.
#[inline]
fn class_has_finalizer(class: &Rc<RefCell<PyClass>>) -> bool {
    let Some(tls) = crate::gil_tls::peek_active_tls() else {
        return false;
    };
    let Ok(borrowed) = class.try_borrow() else {
        return false;
    };
    if is_exact_memory_stream_without_finalizer_borrowed(class, &borrowed) {
        return false;
    }
    let version = borrowed.mutation_version.get();
    if let Some((cached_version, cached_epoch, has_del)) = borrowed.del_slot_cache.get()
        && cached_version != u64::MAX
        && cached_epoch != u64::MAX
        && version == cached_version
        && tls.class_mutation_epoch.get() == cached_epoch
    {
        return has_del;
    }
    drop(borrowed);
    class_has_finalizer_slow(class, version)
}

#[cold]
#[inline(never)]
fn class_has_finalizer_slow(class: &Rc<RefCell<PyClass>>, version: u64) -> bool {
    fn defines_del(class: &Rc<RefCell<PyClass>>) -> bool {
        let Ok(borrowed) = class.try_borrow() else {
            return false;
        };
        borrowed.attrs.contains_key("__del__")
            || borrowed.base.as_ref().is_some_and(defines_del)
            || borrowed.extra_bases.iter().any(defines_del)
    }

    let has_del = defines_del(class);
    if let Ok(borrowed) = class.try_borrow()
        && let Some((version, epoch)) = crate::class_cache_stamp(version)
    {
        borrowed.del_slot_cache.set(Some((version, epoch, has_del)));
    }
    has_del
}

/// Queue `instance` for its `__del__` call. If the queue is unreachable
/// (thread teardown) the value is dropped, which frees the instance now that
/// it is marked finalized.
#[cold]
#[inline(never)]
fn push_pending_finalizer(instance: Value) {
    let _ = LIVE_FINALIZABLE.try_with(|c| c.set(c.get().saturating_sub(1)));
    let _ = PENDING_FINALIZERS.try_with(|q| {
        if let Ok(mut q) = q.try_borrow_mut() {
            q.push(instance);
            if let Some(tls) = crate::gil_tls::try_active_tls() {
                tls.pending_hook_work
                    .raise(crate::gil_tls::PendingHookWork::FINALIZERS);
            }
        }
    });
}

#[cold]
#[inline(never)]
fn queue_finalizable_instance_slow(rc: &Rc<RefCell<PyInstance>>) {
    if !finalizers_armed() {
        return;
    }
    {
        let Ok(mut instance) = rc.try_borrow_mut() else {
            return;
        };
        if instance.attrs.is_finalized() {
            return;
        }
        instance.attrs.mark_finalized();
    }
    push_pending_finalizer(Value::py_instance(Rc::clone(rc)));
}

/// Drop hook for the last `Value` (or bound method) referencing an instance:
/// when its class defines `__del__` and it was not finalized yet, keep the
/// instance alive in the finalizer queue. Identity and weak references are
/// preserved, as in CPython, where `__del__` runs before the object is freed.
///
/// Only called from `#[cold] #[inline(never)] notify_opaque_slot_dropping`, so
/// inlining here never expands `Drop for Value`.
#[inline]
fn queue_finalizer_for_last_ref(rc: &Rc<RefCell<PyInstance>>) {
    if Rc::strong_count(rc) != 1 {
        return;
    }
    {
        let Ok(instance) = rc.try_borrow() else {
            return;
        };
        if instance.attrs.is_finalized() || !class_has_finalizer(&instance.class) {
            if Rc::weak_count(rc) == 0 {
                // No live `Weak<RefCell<PyInstance>>` exists, so this instance
                // has no registered weakref entries and cannot be resurrected
                // before `drop_in_place` invokes `instance_dropping`.
                let addr = &*instance as *const PyInstance as usize;
                let _ = LAST_SKIPPED_INSTANCE.try_with(|c| c.set(addr));
            }
            return;
        }
    }
    queue_finalizable_instance_slow(rc);
}

#[cold]
#[inline(never)]
fn revive_and_queue_finalizer(instance: &mut PyInstance) {
    // The attrs carry the instance's GC link with them (U14b): the entry
    // still names this dying allocation until `gc_track` below re-points
    // it to the revived one. Nothing runs in between.
    let mut attrs = std::mem::take(&mut instance.attrs);
    attrs.mark_finalized();
    let was_tracked = attrs.gc.is_tracked();
    let revived = Rc::new(RefCell::new(PyInstance {
        class: Rc::clone(&instance.class),
        attrs,
    }));
    if was_tracked {
        gc_track(&revived);
    }
    push_pending_finalizer(Value::py_instance(revived));
}

/// Drop hook for an instance whose storage is being destroyed. The last
/// reference was a bare `Rc` rather than a `Value`, so the allocation cannot
/// be kept: the instance's state moves to a fresh allocation that is queued
/// for `__del__` instead, and weak references to the old allocation die.
#[cold]
#[inline(never)]
fn instance_dropping(instance: &mut PyInstance) {
    let addr = instance as *const PyInstance as usize;
    if LAST_SKIPPED_INSTANCE
        .try_with(|c| c.replace(0) == addr)
        .unwrap_or(false)
    {
        return;
    }
    if !instance.attrs.is_finalized() && class_has_finalizer(&instance.class) && finalizers_armed()
    {
        revive_and_queue_finalizer(instance);
    }
    if has_live_weakrefs() {
        notify_object_dropped(addr);
    }
}
