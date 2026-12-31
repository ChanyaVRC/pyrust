// ── Clone ─────────────────────────────────────────────────────────────────────

impl Clone for Value {
    fn clone(&self) -> Self {
        match top16(self.0) {
            // Primitives: just copy bits
            t if t <= TAG_INT => Value::from_bits(self.0),
            // Str
            TAG_STR => {
                // Inline (SSO, #2832): no heap buffer, no refcount — a clone is
                // just a bit-copy.
                if str_is_inline_bits(self.0) {
                    return Value::from_bits(self.0);
                }
                let hdr = (self.0 & PAYLOAD_MASK) as *mut u32;
                unsafe {
                    // rc is stored in bits 31:3. The helper preserves the
                    // layout/ASCII flags in bits 2:0 and turns a saturated
                    // allocation into an immortal sentinel.
                    str_refcount_increment(hdr);
                } // rc++ (bits 31:3)
                Value::from_bits(self.0) // same bits, 0 allocations
            }
            // Tuple — share the backing `Rc<TupleInner>` with the original; an
            // O(1) strong-count bump rather than a deep copy of the backing
            // `Vec<Value>`.  Tuples are immutable, so sharing is sound and
            // identity (`id()`) is inherent to the shared `TupleInner` (#2268).
            TAG_TUPLE => {
                unsafe {
                    Rc::increment_strong_count(self.tuple_inner_ptr());
                }
                Value::from_bits(self.0)
            }
            // List — share the backing Rc<ListInner> with the original so that
            // mutations through any alias propagate to all clones (#305).  The
            // NaN-box pattern is reused directly; we only bump the strong
            // count to keep the Rc alive.  `obj_id` is inherent to the shared
            // `ListInner`, so identity (`id()`) is automatically stable.
            TAG_LIST => {
                unsafe {
                    Rc::increment_strong_count(self.list_inner_ptr());
                }
                Value::from_bits(self.0)
            }
            // Opaque
            TAG_OPAQUE => {
                let slot = unsafe { &*self.opaque_slot_ptr() };
                let strong = slot.strong.get();
                debug_assert!(strong > 0, "cloning a released opaque slot");
                // Match the string header's saturation policy: an impossibly
                // over-shared value leaks rather than wrapping to zero and
                // freeing a live payload.
                slot.strong.set(strong.saturating_add(1));
                Value::from_bits(self.0)
            }
            _ => unreachable!(),
        }
    }
}

// ── Drop ──────────────────────────────────────────────────────────────────────

// NOTE: Keep `Value::bits_need_drop` below in exact lockstep with every arm
// here that releases memory or decrements a refcount.
impl Drop for Value {
    fn drop(&mut self) {
        match top16(self.0) {
            t if t <= TAG_INT => {} // primitives: no heap
            TAG_STR if str_is_inline_bits(self.0) => {
                // Inline (SSO, #2832): bytes live in the NaN-box, nothing to free.
            }
            TAG_STR => unsafe {
                let hdr = (self.0 & PAYLOAD_MASK) as *mut u8;
                let rc_type_ptr = hdr as *mut u32;
                if str_refcount_decrement(rc_type_ptr) {
                    // rc reached 0
                    if *rc_type_ptr & STR_TYPE_B == 0 {
                        // Layout A owns its lazily allocated Unicode cache.
                        let state = *(hdr.add(8) as *const usize);
                        if state != 0 && state & STR_CODEPOINT_LEN_TAG == 0 {
                            drop(Box::from_raw(state as *mut StrUnicodeCache));
                        }
                        let len = *(hdr.add(4) as *const u32) as usize;
                        dealloc(hdr, nanbox_owned_string_layout(len));
                    } else {
                        // Layout B owns a cache for this slice independently
                        // from its Layout A root.
                        let state = *(hdr.add(STR_SLICE_CACHE_OFFSET) as *const usize);
                        if state != 0 && state & STR_CODEPOINT_LEN_TAG == 0 {
                            drop(Box::from_raw(state as *mut StrUnicodeCache));
                        }
                        // A_ptr = ref - offset - 16
                        let ref_ptr = *(hdr.add(8) as *const *mut u8);
                        let offset = *(hdr.add(16) as *const u32) as usize;
                        let a_ptr = ref_ptr.sub(offset + STR_OWNED_HEADER_SIZE);
                        if str_refcount_decrement(a_ptr as *mut u32) {
                            let root_state = *(a_ptr.add(8) as *const usize);
                            if root_state != 0 && root_state & STR_CODEPOINT_LEN_TAG == 0 {
                                drop(Box::from_raw(root_state as *mut StrUnicodeCache));
                            }
                            let root_len = *(a_ptr.add(4) as *const u32) as usize;
                            dealloc(a_ptr, nanbox_owned_string_layout(root_len));
                        }
                        pool_b_dealloc(hdr);
                    }
                }
            },
            // Tuple — decrement the Rc strong count; the Rc layer drops the
            // underlying `TupleInner` (and its `Vec<Value>`) when the count
            // reaches zero (#2268).
            TAG_TUPLE => unsafe {
                Rc::decrement_strong_count(self.tuple_inner_ptr());
            },
            // List — decrement the Rc strong count, recycling uniquely owned
            // `Rc<ListInner>` shells into `POOL_LIST` (#4146).
            TAG_LIST => unsafe {
                let rc = Rc::from_raw(self.list_inner_ptr());
                if Rc::strong_count(&rc) == 1 && Rc::weak_count(&rc) == 0 {
                    crate::pool::pool_list_recycle(rc);
                }
            },
            TAG_OPAQUE => unsafe {
                let ptr = self.opaque_slot_ptr();
                let strong = (*ptr).strong.get();
                debug_assert!(strong > 0, "dropping an already released opaque slot");
                if strong == u32::MAX {
                    // Saturated clones are intentionally immortal; see Clone.
                    return;
                }
                if strong > 1 {
                    (*ptr).strong.set(strong - 1);
                    return;
                }
                // Transition strong to 0 BEFORE dropping the inner `Opaque`
                // payload: any `WeakOpaqueSlot::upgrade` reached re-entrantly
                // during drop sees `strong == 0` and fails cleanly, while the
                // implicit weak reference keeps the slab alive until payload
                // destruction finishes.
                (*ptr).strong.set(0);
                if drop_hooks_active() {
                    notify_opaque_slot_dropping(ptr);
                }
                // Route both `Opaque::Dict` and `Opaque::PyInstance` recycling
                // through a single `#[inline(never)]` helper so `Drop for Value`
                // stack frame size stays strictly unchanged (X15 drop depth, #4146).
                recycle_opaque_body(ptr);
                let weak = (*ptr).weak.get();
                debug_assert!(weak > 0, "opaque slot missing implicit weak reference");
                if weak == 1 {
                    // Matched allocator: hand the slot back to the per-thread pool.
                    pool_opaque_dealloc(ptr as *mut u8);
                } else if weak != u32::MAX {
                    (*ptr).weak.set(weak - 1);
                }
            },
            _ => unreachable!(),
        }
    }
}

/// True iff `opaque` owns no heap buffers, `Rc`s, or drop-needing values,
/// so destroying it requires neither `drop_in_place` nor `trash_enter()`.
#[inline(always)]
fn opaque_is_zero_drop(opaque: &Opaque) -> bool {
    match opaque {
        Opaque::SmallBytes { .. }
        | Opaque::Range { .. }
        | Opaque::PyInt64(_)
        | Opaque::Complex(_, _) => true,
        Opaque::SmallTuple1 { items: [a], .. } => !Value::bits_need_drop(a.0),
        Opaque::SmallTuple2 { items: [a, b], .. } => {
            !Value::bits_need_drop(a.0) && !Value::bits_need_drop(b.0)
        }
        Opaque::SmallTuple3 {
            items: [a, b, c], ..
        } => {
            !Value::bits_need_drop(a.0)
                && !Value::bits_need_drop(b.0)
                && !Value::bits_need_drop(c.0)
        }
        _ => false,
    }
}

/// True iff dropping `v` can drop child values or containers.
#[inline(always)]
fn value_needs_trash(v: &Value) -> bool {
    if !Value::bits_need_drop(v.0) {
        return false;
    }
    if top16(v.0) == TAG_OPAQUE {
        // SAFETY: `top16(v.0) == TAG_OPAQUE` guarantees `v` points to a
        // live, aligned, initialized `OpaqueSlot`.
        return !opaque_is_zero_drop(unsafe { &*v.opaque_ptr() });
    }
    true
}

/// True iff dropping `key` releases heap memory or decrements a refcount.
#[inline(always)]
fn pykey_needs_drop(key: &PyKey) -> bool {
    match key {
        PyKey::Int(_)
        | PyKey::Float(_)
        | PyKey::Bool(_)
        | PyKey::None
        | PyKey::Ellipsis
        | PyKey::NotImplemented
        | PyKey::Complex(_, _) => false,
        PyKey::Str(v) => Value::bits_need_drop(v.0),
        PyKey::BigInt(_)
        | PyKey::FrozenSet(_)
        | PyKey::Tuple(_)
        | PyKey::Bytes(_)
        | PyKey::Object { .. } => true,
    }
}

impl PyDict {
    /// True iff dropping or clearing this dict releases any heap key or value.
    #[inline(always)]
    pub(crate) fn has_drop_children(&self) -> bool {
        self.entries
            .iter()
            .any(|(k, v)| pykey_needs_drop(k) || Value::bits_need_drop(v.0))
    }
}

impl PySet {
    /// True iff dropping or clearing this set releases any heap key.
    #[inline(always)]
    pub(crate) fn has_drop_children(&self) -> bool {
        self.entries.iter().any(pykey_needs_drop)
    }
}

#[inline(never)]
fn native_state_non_none_needs_trash(state: &NativeStatePayload) -> bool {
    match state {
        NativeStatePayload::None => false,
        NativeStatePayload::InlineOps(cell) => cell.ops.gc_traverse.is_some(),
        NativeStatePayload::Inline(_) | NativeStatePayload::Builtin(_) => true,
    }
}

impl PyInstance {
    /// True iff recycling this uniquely-owned instance can drop child values
    /// or a uniquely-owned class.
    #[inline(always)]
    pub(crate) fn has_trash_children(&self) -> bool {
        if Rc::strong_count(&self.class) == 1 || Value::bits_need_drop(self.attrs.dict_ref.0) {
            return true;
        }
        if !self.attrs.entries.is_empty()
            && self
                .attrs
                .entries
                .iter()
                .any(|(_, v)| Value::bits_need_drop(v.0))
        {
            return true;
        }
        let Some(aux) = self.attrs.aux.as_deref() else {
            return false;
        };
        if Value::bits_need_drop(aux.builtin_data.0) {
            return true;
        }
        if !aux.member_slots.is_empty()
            && aux
                .member_slots
                .iter()
                .any(|(_, v)| Value::bits_need_drop(v.0))
        {
            return true;
        }
        let slots = aux.native_slots.as_slice();
        let mut i = 0;
        while i < slots.len() {
            if value_needs_trash(&slots[i].1) {
                return true;
            }
            i += 1;
        }
        match &aux.native_state {
            NativeStatePayload::None => false,
            other => native_state_non_none_needs_trash(other),
        }
    }
}

/// Destroy the `Opaque` payload of a dying `OpaqueSlot`, routing uniquely
/// owned `Dict` (#3589), `Bytes` (#4166), and non-finalizable `PyInstance`
/// (#4146) bodies into their bounded per-thread pools.
///
/// Runs *after* [`notify_opaque_slot_dropping`], so any finalizable instance
/// queued for `__del__` already has `Rc::strong_count >= 2` and bypasses
/// recycling, and any live weakref or `obj.__dict__` proxy vetoes recycling
/// via `Rc::weak_count > 0` or `Rc::strong_count > 1`.
#[inline(never)]
unsafe fn recycle_opaque_body(slot_ptr: *mut OpaqueSlot) {
    // SAFETY: `(*slot_ptr).strong` transitioned `1 -> 0` in caller; `value` is
    // initialized and exclusively owned by this teardown.
    let opaque_ptr = unsafe { std::ptr::addr_of_mut!((*slot_ptr).value).cast::<Opaque>() };
    // SAFETY: `opaque_ptr` is valid, aligned, and initialized.
    match unsafe { &*opaque_ptr } {
        Opaque::SmallBytes { .. }
        | Opaque::Range { .. }
        | Opaque::PyInt64(_)
        | Opaque::Complex(_, _) => return,
        Opaque::SmallTuple1 { items: [a], .. } if !Value::bits_need_drop(a.0) => return,
        Opaque::SmallTuple2 { items: [a, b], .. }
            if !Value::bits_need_drop(a.0) && !Value::bits_need_drop(b.0) =>
        {
            return;
        }
        Opaque::SmallTuple3 {
            items: [a, b, c], ..
        } if !Value::bits_need_drop(a.0)
            && !Value::bits_need_drop(b.0)
            && !Value::bits_need_drop(c.0) =>
        {
            return;
        }
        Opaque::Bytes(rc)
            if Rc::strong_count(rc) == 1
                && Rc::weak_count(rc) == 0
                // SAFETY: `slot_ptr` is the valid dying `OpaqueSlot`.
                && unsafe { (*slot_ptr).weak.get() == 1 } =>
        {
            // SAFETY: `(*slot_ptr).strong` is already 0 and `rc` is uniquely
            // owned (`strong == 1, weak == 0, slot.weak == 1`); moving `rc` out
            // transfers sole ownership to `pool_bytes_recycle` (#4166).
            let body = unsafe {
                match std::ptr::read(opaque_ptr) {
                    Opaque::Bytes(rc) => rc,
                    _ => unreachable!(),
                }
            };
            crate::pool::pool_bytes_recycle(body);
            return;
        }
        Opaque::Bytes(_) | Opaque::PyBigInt(_) | Opaque::BigRange(_) => {
            // SAFETY: Leaf heap opaques hold no child values; `opaque_ptr` is
            // valid and exclusively owned by this teardown.
            unsafe { std::ptr::drop_in_place(opaque_ptr) };
            return;
        }
        Opaque::Dict(rc) if Rc::strong_count(rc) == 1 && Rc::weak_count(rc) == 0 => {
            // SAFETY: `(*slot_ptr).strong` is already 0 so no reader can
            // observe `(*slot_ptr).value` again; moving `rc` straight out
            // avoids bouncing strong_count 1 -> 2 -> 1.
            let body = unsafe {
                match std::ptr::read(opaque_ptr) {
                    Opaque::Dict(rc) => rc,
                    _ => unreachable!(),
                }
            };
            pool_dict_recycle(body);
            return;
        }
        Opaque::Set(rc)
            if Rc::strong_count(rc) == 1
                && Rc::weak_count(rc) == 0
                // SAFETY: `slot_ptr` is the valid dying `OpaqueSlot`.
                && unsafe { (*slot_ptr).weak.get() == 1 } =>
        {
            // SAFETY: `(*slot_ptr).strong` is already 0 and `rc` is uniquely
            // owned (`strong == 1, weak == 0, slot.weak == 1`); moving `rc` out
            // transfers sole ownership to `pool_set_recycle` (#4206).
            let body = unsafe {
                match std::ptr::read(opaque_ptr) {
                    Opaque::Set(rc) => rc,
                    _ => unreachable!(),
                }
            };
            crate::pool::pool_set_recycle(body);
            return;
        }
        Opaque::PyInstance(rc)
            if Rc::strong_count(rc) == 1
                && Rc::weak_count(rc) == 0
                // SAFETY: `slot_ptr` is the valid dying `OpaqueSlot`.
                && unsafe { (*slot_ptr).weak.get() == 1 } =>
        {
            let hooks = drop_hooks_active();
            let finalizable = hooks
                && finalizers_armed()
                && rc
                    .try_borrow()
                    .ok()
                    .is_none_or(|inst| class_has_finalizer(&inst.class));
            if !finalizable {
                if hooks {
                    let _ = LAST_SKIPPED_INSTANCE.try_with(|c| c.set(0));
                }
                // SAFETY: `(*slot_ptr).strong` is already 0 and `rc` is
                // uniquely owned (`strong == 1, weak == 0`); moving `rc` out
                // transfers sole ownership to `pool_instance_recycle`.
                let body = unsafe {
                    match std::ptr::read(opaque_ptr) {
                        Opaque::PyInstance(rc) => rc,
                        _ => unreachable!(),
                    }
                };
                crate::pool::pool_instance_recycle(body);
                return;
            }
        }
        _ => {}
    }
    // Trashcan (#4325): past the depth limit, park the payload for the
    // outermost teardown instead of recursing through nested containers.
    let Some(_trash) = crate::pool::trash_enter() else {
        // SAFETY: `strong` is already 0, so nothing reads `value` again and
        // the caller only frees the slot memory; the payload moves out once.
        crate::pool::trash_defer(crate::pool::Trash::Opaque(unsafe {
            std::ptr::read(opaque_ptr)
        }));
        return;
    };
    if let Opaque::UserFunction(rc) = unsafe { &*opaque_ptr }
        && matches!(rc.kind, UserFunctionKind::Regular)
        && Rc::strong_count(rc) == 1
        && Rc::weak_count(rc) == 0
        // SAFETY: `slot_ptr` is the valid dying `OpaqueSlot`.
        && unsafe { (*slot_ptr).weak.get() == 1 }
    {
        // SAFETY: `(*slot_ptr).strong` is already 0 and `rc` is uniquely owned
        // (`strong == 1, weak == 0, slot.weak == 1`); moving `rc` out transfers
        // sole ownership to `pool_user_function_recycle` (#4208).
        let body = unsafe {
            match std::ptr::read(opaque_ptr) {
                Opaque::UserFunction(rc) => rc,
                _ => unreachable!(),
            }
        };
        crate::pool::pool_user_function_recycle(body);
        return;
    }
    // SAFETY: `opaque_ptr` is valid, aligned, initialized, and exclusively owned.
    unsafe { std::ptr::drop_in_place(opaque_ptr) };
}

// ── Bulk register-window init & tag-filtered teardown (#3819) ────────────────

#[cold]
#[inline(never)]
fn extend_unset_reserve(vec: &mut Vec<Value>, additional: usize) {
    vec.reserve(additional);
}

#[cold]
#[inline(never)]
fn drop_bits_cold(bits: u64) {
    drop(Value::from_bits(bits));
}

/// Drop `first_heap` and then scan `(first_heap + 1)..end`, dropping every
/// remaining heap-tagged slot in ascending index order.
///
/// If any destructor panics, `RemainingTailGuard` still drops all remaining
/// heap slots in ascending index order, matching [`Vec::truncate`].
///
/// Keeping this as a single exit call out of [`Value::truncate_values`] means
/// the hot tag-scan loop has zero calls inside its body (avoiding callee-saved
/// register spills in `vm_tramp_return`) and makes at most one out-of-line call
/// per frame teardown regardless of how many heap values a frame holds.
///
/// # Safety
/// `first_heap < end`, `first_heap` satisfies `Value::bits_need_drop`, and
/// every element in `first_heap..end` must be an initialized `Value`
/// exclusively owned by this teardown (already detached from its owning `Vec`
/// via `set_len`).
#[inline(never)]
unsafe fn drop_heap_tail(first_heap: *mut Value, end: *mut Value) {
    struct RemainingTailGuard {
        cur: *mut Value,
        end: *mut Value,
    }

    impl Drop for RemainingTailGuard {
        #[cold]
        #[inline(never)]
        fn drop(&mut self) {
            while self.cur < self.end {
                // SAFETY: `self.cur < self.end` points to an initialized tail
                // element exclusively owned by this guard. Advancing `self.cur`
                // before `drop_in_place` prevents double-drop if a nested drop
                // panics.
                unsafe {
                    let s = self.cur;
                    self.cur = self.cur.add(1);
                    if Value::bits_need_drop((*s).0) {
                        std::ptr::drop_in_place(s);
                    }
                }
            }
        }
    }

    // SAFETY: `first_heap < end`, so `first_heap.add(1) <= end` and all
    // elements in `first_heap..end` belong exclusively to this teardown.
    let mut guard = RemainingTailGuard {
        cur: unsafe { first_heap.add(1) },
        end,
    };
    // SAFETY: `first_heap` is valid, aligned, initialized, and exclusively owned.
    unsafe {
        std::ptr::drop_in_place(first_heap);
    }
    while guard.cur < guard.end {
        // SAFETY: `guard.cur < guard.end` points to an initialized tail element
        // exclusively owned by this teardown. Advancing `guard.cur` before
        // `drop_in_place` ensures an unwind skips `s` and drops only the
        // remaining slots.
        unsafe {
            let s = guard.cur;
            guard.cur = guard.cur.add(1);
            if Value::bits_need_drop((*s).0) {
                std::ptr::drop_in_place(s);
            }
        }
    }
    std::mem::forget(guard);
}

impl Value {
    /// Returns `true` iff `bits` encodes a heap-allocated `Value` whose
    /// [`Drop`] implementation actually releases memory or decrements a
    /// refcount.
    ///
    /// MUST stay in exact lockstep with `impl Drop for Value` above:
    /// - `top16 <= TAG_INT` (covers `UNSET_BITS`, `NOT_IMPLEMENTED_BITS`,
    ///   `ELLIPSIS_BITS`, floats, `None`, `bool`, inline `i48` ints) -> `false`
    /// - `TAG_STR` with `STR_INLINE_MARK` set (SSO inline string) -> `false`
    /// - `TAG_STR` (heap Layout A/B), `TAG_TUPLE`, `TAG_LIST`, `TAG_OPAQUE`
    ///   -> `true`
    #[inline(always)]
    pub(crate) fn bits_need_drop(bits: u64) -> bool {
        bits >= TAG_STR_BITS && !(top16(bits) == TAG_STR && str_is_inline_bits(bits))
    }

    #[inline(always)]
    pub(crate) fn needs_drop(&self) -> bool {
        Self::bits_need_drop(self.0)
    }

    /// Overwrite `self` with the canonical Python `bool` `b` (#4248).
    ///
    /// Writes the tagged `bool` bits first so `self` holds a valid primitive
    /// before any destructor runs, skips `Drop::drop` entirely when the
    /// previous slot held a primitive or inline string, and routes heap-owned
    /// values to a cold out-of-line helper.
    #[inline(always)]
    pub fn set_bool(&mut self, b: bool) {
        let old = self.0;
        self.0 = TAG_BOOL_BITS | u64::from(b);
        if Self::bits_need_drop(old) {
            drop_bits_cold(old);
        }
    }

    /// Clone `self`, copying primitive and inline-string NaN-box bits inline
    /// and delegating heap-owned values to [`Clone::clone`] (#4248).
    ///
    /// Guarantees hot argument-copy loops (e.g. `vm_tramp_try_user_fn`) never
    /// suffer an out-of-line `Value::clone` call on immediate/inline values
    /// even when LLVM declines to inline the full 5-arm `Clone` body.
    #[inline(always)]
    pub fn clone_inline_fast(&self) -> Self {
        if !Self::bits_need_drop(self.0) {
            Value::from_bits(self.0)
        } else {
            self.clone()
        }
    }

    /// Append `n` `Value::unset()` slots to `vec` without per-slot `Clone`.
    ///
    /// When `vec` already has sufficient spare capacity (as guaranteed by the
    /// VM trampoline gates), this avoids any allocation or `Clone` dispatch
    /// and compiles to a branch-free fill over `spare_capacity_mut()[..n]`
    /// followed by `set_len`.
    #[inline(always)]
    pub fn extend_unset(vec: &mut Vec<Value>, n: usize) {
        let old_len = vec.len();
        if vec.capacity() - old_len < n {
            extend_unset_reserve(vec, n);
        }
        // SAFETY: the capacity check above guarantees `vec.capacity() - old_len >= n`,
        // so `old_len..old_len + n` lies within `vec`'s allocated buffer.
        // Writing `Value::from_bits(UNSET_BITS)` to every slot initializes all
        // `n` elements before `set_len(old_len + n)`.
        unsafe {
            let dst = vec.as_mut_ptr().add(old_len);
            for i in 0..n {
                dst.add(i).write(Value::from_bits(UNSET_BITS));
            }
            vec.set_len(old_len + n);
        }
    }

    /// Truncate `vec` to `base`, running [`Drop`] only on tail slots whose
    /// NaN-box tag refers to a heap allocation.
    ///
    /// Shrinks `vec.len()` to `base` before dropping any tail slot so a panic
    /// in a destructor can never double-drop elements, and drops remaining
    /// heap tail slots in ascending index order via an unwind guard, matching
    /// [`Vec::truncate`].
    #[inline(always)]
    pub fn truncate_values(vec: &mut Vec<Value>, base: usize) {
        let old_len = vec.len();
        if base >= old_len {
            return;
        }
        // SAFETY: `base < old_len`, so `base..old_len` lies strictly inside
        // `vec`'s initialized prefix. Setting `len = base` first detaches the
        // tail from `vec`, preventing double-drop if a destructor panics.
        unsafe {
            let ptr = vec.as_mut_ptr();
            vec.set_len(base);
            let mut cur = ptr.add(base);
            let end = ptr.add(old_len);
            while cur < end {
                if Self::bits_need_drop((*cur).0) {
                    drop_heap_tail(cur, end);
                    return;
                }
                cur = cur.add(1);
            }
        }
    }
}
