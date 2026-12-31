// ---------------------------------------------------------------------------
// BinOp / GetAttr / SetAttr inline-cache machinery, extracted from the `vm.rs`
// `run_bytecode_inner_impl` dispatch loop.
//
// These three `#[inline(always)]` methods carry the FULL body of the
// `Insn::BinOp` / `Insn::GetAttr` / `Insn::SetAttr` dispatch arms — both the
// cache-hit fast path and the slow-path cache fill / invalidation.  The dispatch
// arm in `vm.rs` becomes a single `vm_try!(self.exec_*(...))` call, so any error
// the slow path returns is routed through the active exception handler stack
// exactly as the old inline `vm_try!(...)` did.
//
// The bodies are a mechanical relocation of the old inline blocks:
//   - `vm_try!(expr)` → `expr?` (error propagation is now via `?`, and the
//     caller's `vm_try!` does the handler-stack routing);
//   - `pool_get!(code.names, idx, "name")` → an inline `code.names.get(..)`
//     with the identical out-of-range `PyError::Runtime` message.
// No cache-fill / invalidation / megamorphic logic changed — the inline caches
// are correctness-critical (#1912 / #1998 / #2102 / #2108) and must stay
// byte-identical.  `#[inline(always)]` keeps codegen at the dispatch site
// identical to when these lived inline; the PR bench table confirms zero
// regression on the hot int-arith / float / str / attr-read / attr-write paths.
// ---------------------------------------------------------------------------

#[inline]
fn set_binop_cache(
    code: &crate::bytecode::FnCode,
    slot: usize,
    entry: crate::bytecode::BinOpCacheEntry,
) {
    let mut cache = code.binop_cache.borrow_mut();
    if cache.is_empty() {
        cache.resize(code.insns.len(), crate::bytecode::BinOpCacheEntry::Empty);
    }
    if let Some(cell) = cache.get_mut(slot) {
        *cell = entry;
    }
}

/// Outcome of probing a cached plain `@property` read (#3382 / #3825 / #4228).
enum PropertyGetHit {
    /// Zero-frame inline getter hit (`self._x` / slot / `return None`).
    Inline(Value),
    /// General getter hit: invoke `fget(receiver)` on the call trampoline.
    Call(Rc<pyrust_core::UserFunction>, Value),
}

/// Borrow `&FnCode` directly out of `UserFunction::precompiled_code` without
/// invoking `<dyn Any>::type_id()` (same invariant as `vm_precompiled_fn_code`
/// in `vm/trampoline.rs`).
#[inline(always)]
fn property_precompiled_fn_code(f: &pyrust_core::UserFunction) -> Option<&crate::bytecode::FnCode> {
    let any = f.precompiled_code.as_deref()?;
    debug_assert!(
        any.is::<crate::bytecode::FnCode>(),
        "UserFunction::precompiled_code must store crate::bytecode::FnCode"
    );
    // SAFETY: Every `Some` value installed into `UserFunction::precompiled_code`
    // is an `Rc<crate::bytecode::FnCode>`, and the returned reference borrows
    // from `f` for its lifetime.
    Some(unsafe { &*(any as *const dyn std::any::Any as *const crate::bytecode::FnCode) })
}

/// Probe `fget`'s own `attr_cache[0]` for a validated `InstanceAttr` /
/// `SlotAttr` / `PolyAttr` read against the already-borrowed receiver `inst`
/// (#4228, #4241).
///
/// `entry`'s `(class_ptr, class_version, epoch)` have already been validated
/// against `inst` and `class_epoch()` (`!= u64::MAX`) by `try_property_get_hit`,
/// so exact equality against the inner cache entry's stamp is equivalent to a
/// full `class_cache_stamp_matches` check without a second `inst.class.borrow()`
/// or TLS epoch load.
///
/// Kept `#[inline(never)]` so the ~1.5–2 KB inner-cache probe stays out of
/// `run_bytecode_inner_impl` (#4241), and returns `Value::unset()` on miss so
/// all 4 arguments and the 8-byte return value stay in registers on x64.
#[inline(never)]
fn try_inline_property_self_attr(
    inst: &pyrust_core::PyInstance,
    entry: &crate::bytecode::PropertyGetCacheEntry,
    fget: &pyrust_core::UserFunction,
    inner_name_idx: u16,
) -> Value {
    use crate::bytecode::{AttrCacheEntry, PolyAttrStorage, SlotAttrStorage};
    let inst_class_ptr = entry.class_ptr.as_ptr();
    let inst_class_version = entry.class_version;
    let current_epoch = entry.epoch;
    let Some(fget_code) = property_precompiled_fn_code(fget) else {
        return Value::unset();
    };
    let Ok(inner_cache) = fget_code.attr_cache.try_borrow() else {
        return Value::unset();
    };
    let Some(first_entry) = inner_cache.get(0) else {
        return Value::unset();
    };
    match first_entry {
        AttrCacheEntry::InstanceAttr { entry: inner_entry } => {
            if inst_class_ptr != inner_entry.class_ptr.as_ptr()
                || inst_class_version != inner_entry.class_version
                || current_epoch != inner_entry.epoch
            {
                return Value::unset();
            }
            inst.attrs
                .get_hinted_keyed(
                    &inner_entry.key,
                    inner_entry.key_interned,
                    &inner_entry.index_hint,
                )
                .map(Value::clone_inline_fast)
                .unwrap_or_else(Value::unset)
        }
        AttrCacheEntry::SlotAttr(slot_entry) => {
            if inst_class_ptr != slot_entry.class_ptr.as_ptr()
                || inst_class_version != slot_entry.class_version
                || current_epoch != slot_entry.epoch
            {
                return Value::unset();
            }
            match &slot_entry.storage {
                SlotAttrStorage::Member(slot_id) => inst
                    .attrs
                    .get_member_slot(*slot_id)
                    .cloned()
                    .unwrap_or_else(Value::unset),
                SlotAttrStorage::Native(slot) => {
                    native_slot_cache_read(&inst.attrs, slot).unwrap_or_else(Value::unset)
                }
            }
        }
        AttrCacheEntry::PolyAttr(poly) => {
            let Some(shape) = poly.shape_for(inst_class_ptr) else {
                return Value::unset();
            };
            if inst_class_version != shape.class_version || current_epoch != shape.epoch {
                return Value::unset();
            }
            match &shape.storage {
                PolyAttrStorage::Dict(index_hint) => {
                    let Some(name) = fget_code.names.get(inner_name_idx as usize) else {
                        return Value::unset();
                    };
                    inst.attrs
                        .get_hinted(name.as_str(), index_hint)
                        .cloned()
                        .unwrap_or_else(Value::unset)
                }
                PolyAttrStorage::Slot(slot_id) => inst
                    .attrs
                    .get_member_slot(*slot_id)
                    .cloned()
                    .unwrap_or_else(Value::unset),
                PolyAttrStorage::Native(slot) => {
                    native_slot_cache_read(&inst.attrs, slot).unwrap_or_else(Value::unset)
                }
            }
        }
        _ => Value::unset(),
    }
}

/// Cold helper for binding non-regular cached class-attribute functions
/// (`ClassMethod`, `StaticMethod`, `Builtin`) out of `run_bytecode_inner_impl`
/// (#4241). Returns `Value::unset()` on miss so the return value stays in `rax`
/// without allocating an `Option<Value>` `sret` stack slot in the VM loop.
#[cold]
#[inline(never)]
fn bind_class_attr_special_fn(
    unbound_val: Value,
    class_ptr: &std::rc::Weak<std::cell::RefCell<pyrust_core::PyClass>>,
    inst_rc: &Rc<std::cell::RefCell<pyrust_core::PyInstance>>,
) -> Value {
    use pyrust_core::UserFunctionKind;
    let Some(pyrust_core::Opaque::UserFunction(f)) =
        unbound_val.as_some().and_then(Value::as_opaque)
    else {
        return unbound_val;
    };
    match f.kind {
        UserFunctionKind::ClassMethod => {
            let f = Rc::clone(f);
            drop(unbound_val);
            class_ptr.upgrade().map_or_else(Value::unset, |class_rc| {
                Value::class_bound_method(f, class_rc)
            })
        }
        UserFunctionKind::StaticMethod => {
            let res = if let Some(inner) = f.wrapped_func.as_ref() {
                Value::user_function(Rc::clone(inner))
            } else {
                Value::with_function_kind(Rc::clone(f), UserFunctionKind::Regular)
            };
            drop(unbound_val);
            res
        }
        UserFunctionKind::Builtin(_) => {
            bind_builtin_attribute(unbound_val, Rc::clone(inst_rc)).unwrap_or_else(Value::unset)
        }
        UserFunctionKind::Regular => unreachable!("Regular functions bind inline"),
    }
}

/// Out-of-line probe for `AttrCacheEntry::NativePropertyGet` (#4015, #4241):
/// validates the class stamp and checks that the property still holds the
/// observed getter, keeping `PropertyState` downcast code out of
/// `run_bytecode_inner_impl`.
#[inline(never)]
fn try_native_property_get_hit(
    entry: &crate::bytecode::AttrCacheEntry,
    obj_val: &Value,
) -> Option<crate::builtin_registry::BuiltinDispatchFn> {
    let crate::bytecode::AttrCacheEntry::NativePropertyGet(entry) = entry else {
        return None;
    };
    let inst_rc = obj_val.as_py_instance_rc()?;
    let hit = {
        let inst = inst_rc.borrow();
        Rc::as_ptr(&inst.class) == entry.class_ptr.as_ptr()
            && pyrust_core::class_cache_stamp_matches(
                inst.class.borrow().mutation_version.get(),
                entry.class_version,
                entry.epoch,
            )
    };
    hit.then(|| entry.current_dispatch()).flatten()
}

/// Out-of-line probe for `AttrCacheEntry::TupleItem` (`namedtuple` field
/// descriptor reads), keeping cold descriptor code and stack slots out of
/// `run_bytecode_inner_impl` (#4241). Returns `Value::unset()` on miss.
#[inline(never)]
fn try_tuple_item_attr_hit(entry: &crate::bytecode::TupleItemCacheEntry, obj_val: &Value) -> Value {
    let Some(inst_rc) = obj_val.as_py_instance_rc() else {
        return Value::unset();
    };
    let inst = inst_rc.borrow();
    if Rc::as_ptr(&inst.class) == entry.class_ptr.as_ptr()
        && pyrust_core::class_cache_stamp_matches(
            inst.class.borrow().mutation_version.get(),
            entry.class_version,
            entry.epoch,
        )
    {
        inst.attrs
            .builtin_data()
            .and_then(Value::as_tuple)
            .and_then(|items| items.get(entry.index))
            .cloned()
            .unwrap_or_else(Value::unset)
    } else {
        Value::unset()
    }
}

/// Out-of-line probe for `AttrCacheEntry::NativeClassMethod`, keeping cold
/// classmethod binding code and `Option<Value>` `sret` slots out of
/// `run_bytecode_inner_impl` (#4241). Returns `Value::unset()` on miss.
#[inline(never)]
fn try_native_class_method_attr_hit(
    entry: &crate::bytecode::NativeClassMethodCacheEntry,
    obj_val: &Value,
) -> Value {
    let Some(pyrust_core::Opaque::PyClass(class)) = obj_val.as_some().and_then(Value::as_opaque)
    else {
        return Value::unset();
    };
    if Rc::as_ptr(class) == entry.class_ptr.as_ptr()
        && pyrust_core::class_cache_stamp_matches(
            class.borrow().mutation_version.get(),
            entry.class_version,
            entry.epoch,
        )
    {
        bind_cached_native_class_method(&entry.plan, Rc::clone(class)).unwrap_or_else(Value::unset)
    } else {
        Value::unset()
    }
}

/// Validate a cached plain `@property` read (#3382 / #3825 / #4228) against
/// `regs[obj]`, serving trivial `SelfAttr` / `ReturnNone` getters inline
/// without opening a call frame when all safety guards hold.
///
/// `property` is a data descriptor, so it wins over the instance `__dict__` and
/// the hit does not probe `inst.attrs` for the property name itself. The class
/// guards below validate the descriptor; the fill policy already excluded
/// `__getattribute__` / `__getattr__` / `property` subclasses / non-function
/// getters.
#[inline(always)]
fn try_property_get_hit(
    interp: &Interpreter,
    regs: &RegSlice,
    entry: &crate::bytecode::PropertyGetCacheEntry,
    obj: crate::bytecode::Reg,
) -> Option<PropertyGetHit> {
    use crate::bytecode::InlinePropGetter;
    let obj_val = &regs[obj as usize];
    let inst_rc = obj_val.as_py_instance_rc()?;
    let inst = inst_rc.borrow();
    if Rc::as_ptr(&inst.class) != entry.class_ptr.as_ptr() {
        return None;
    }
    let inst_class_version = inst.class.borrow().mutation_version.get();
    if !pyrust_core::class_cache_stamp_matches(inst_class_version, entry.class_version, entry.epoch)
    {
        return None;
    }
    let fget = entry.fget.upgrade_user_function()?;
    if entry.inline_getter != InlinePropGetter::None
        && interp.vm_hooks_flags & VM_HOOK_FRAME_EVENTS == 0
        && !fget.code_rebound.get()
        && super::call_depth() < super::max_call_depth(interp)
    {
        match entry.inline_getter {
            InlinePropGetter::SelfAttr { inner_name_idx } => {
                let val = try_inline_property_self_attr(&inst, entry, &fget, inner_name_idx);
                if !val.is_unset() {
                    return Some(PropertyGetHit::Inline(val));
                }
            }
            InlinePropGetter::ReturnNone => {
                return Some(PropertyGetHit::Inline(Value::none()));
            }
            InlinePropGetter::None => {}
        }
    }
    drop(inst);
    Some(PropertyGetHit::Call(fget, obj_val.clone()))
}

/// Result of probing/dispatching the `PyInstance` user-dunder / native-cmp
/// inline cache from `exec_binop_cold_state` (#4123).
enum BinOpInstanceCacheOutcome {
    UserDunder(Rc<UserFunction>),
    Handled,
    Miss,
}

impl Interpreter {
    /// Cold fallback for `exec_binop`: evaluates `eval_binary` without changing
    /// the site's cache state (e.g. edge cases like float div-by-zero or
    /// unsupported ops on specialized types).
    #[cold]
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn exec_binop_eval_slow(
        &mut self,
        regs: &mut RegSlice,
        code: &crate::bytecode::FnCode,
        cache_slot: usize,
        dst: crate::bytecode::Reg,
        lhs: crate::bytecode::Reg,
        op: BinaryOp,
        rhs: crate::bytecode::Reg,
        num_locals: crate::bytecode::Reg,
    ) -> Result<()> {
        let l = vm_read(regs, lhs, num_locals)?;
        let r = vm_read(regs, rhs, num_locals)?;
        let cur_line = code.line_at(cache_slot);
        let pushed_line = cur_line != 0;
        if pushed_line {
            self.cold
                .call_site_lines
                .push((regs.non_null_ptr().as_ptr(), cur_line));
        }
        let result = self.eval_binary(l, op, r);
        if pushed_line {
            self.cold.call_site_lines.pop();
        }
        regs[dst as usize] = result?;
        Ok(())
    }

    /// Cold deopt fallback for `exec_binop`: transitions a specialized site to
    /// `Megamorphic` on a type mismatch and delegates to `eval_binary`.
    #[cold]
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn exec_binop_deopt_slow(
        &mut self,
        regs: &mut RegSlice,
        code: &crate::bytecode::FnCode,
        cache_slot: usize,
        dst: crate::bytecode::Reg,
        lhs: crate::bytecode::Reg,
        op: BinaryOp,
        rhs: crate::bytecode::Reg,
        num_locals: crate::bytecode::Reg,
    ) -> Result<()> {
        set_binop_cache(
            code,
            cache_slot,
            crate::bytecode::BinOpCacheEntry::Megamorphic,
        );
        self.exec_binop_eval_slow(regs, code, cache_slot, dst, lhs, op, rhs, num_locals)
    }

    /// Execute a validated `UserDunderCacheEntry::NativeHit` comparison dunder
    /// (#4075).
    ///
    /// Kept out of line from `exec_binop_cold_state` so `UserFunction`
    /// binary-op IC hits do not grow their stack frame with the two-argument
    /// native call buffer.  Uses a local stack array (`[Value; 2]` or
    /// `[ExpandedCallArg; 2]`), so nested/re-entrant comparisons and error
    /// unwinding need no mutable interpreter buffer restore.  A
    /// `NotImplemented` result resumes through
    /// [`Interpreter::eval_binary_after_forward_not_implemented`] without
    /// re-cloning the operands.
    #[inline(never)]
    fn exec_native_cmp_dunder_hit(
        &mut self,
        dispatch: crate::bytecode::NativeComparisonDispatch,
        op: BinaryOp,
        left: Value,
        right: Value,
    ) -> Result<Value> {
        use crate::bytecode::NativeComparisonDispatch;
        match dispatch {
            NativeComparisonDispatch::Fast(fast) => {
                let call_args = [left, right];
                let result = fast(self, &call_args)?;
                if matches!(result.kind(), ValueKind::NotImplemented) {
                    let [l, r] = call_args;
                    return self.eval_binary_after_forward_not_implemented(l, op, r);
                }
                Ok(result)
            }
            NativeComparisonDispatch::Expanded(expanded) => {
                let call_args = [
                    ExpandedCallArg {
                        name: None,
                        value: left,
                    },
                    ExpandedCallArg {
                        name: None,
                        value: right,
                    },
                ];
                let result = expanded(self, &call_args)?;
                if matches!(result.kind(), ValueKind::NotImplemented) {
                    let [l, r] = call_args;
                    return self.eval_binary_after_forward_not_implemented(l.value, op, r.value);
                }
                Ok(result)
            }
        }
    }

    /// Outlined `PyInstance` user-dunder & native comparison cache dispatch
    /// (#3572, #4075, #4123).
    ///
    /// Kept out of line from `exec_binop_cold_state` so non-instance cold
    /// binary ops (`str % x`, `bytes % x`, etc.) do not pay `Value::clone`
    /// drop glue, `probe_user_dunder_cache` code size, or frame spills from
    /// the native comparison call site.
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn exec_binop_instance_cache(
        &mut self,
        regs: &mut RegSlice,
        code: &crate::bytecode::FnCode,
        cache_slot: usize,
        dst: crate::bytecode::Reg,
        lhs: crate::bytecode::Reg,
        op: BinaryOp,
        rhs: crate::bytecode::Reg,
    ) -> Result<BinOpInstanceCacheOutcome> {
        match probe_user_dunder_cache(code, cache_slot, &regs[lhs as usize], &regs[rhs as usize]) {
            BinOpInstanceCacheProbe::UserDunder(function) => {
                Ok(BinOpInstanceCacheOutcome::UserDunder(function))
            }
            BinOpInstanceCacheProbe::NativeCmp(dispatch) => {
                if self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS == 0 {
                    regs[dst as usize] = self.exec_native_cmp_dunder_hit(
                        dispatch,
                        op,
                        regs[lhs as usize].clone(),
                        regs[rhs as usize].clone(),
                    )?;
                    return Ok(BinOpInstanceCacheOutcome::Handled);
                }
                Ok(BinOpInstanceCacheOutcome::Miss)
            }
            BinOpInstanceCacheProbe::Miss => {
                fill_user_dunder_cache(
                    code,
                    cache_slot,
                    &regs[lhs as usize],
                    &regs[rhs as usize],
                    UserDunderSite::Binary(op),
                );
                Ok(BinOpInstanceCacheOutcome::Miss)
            }
        }
    }

    /// Cold cache-state handler for `exec_binop`: warms `Empty` / `Counting`
    /// sites and evaluates `Megamorphic` / `Specialized(Int | Other)` through
    /// `eval_binary`.
    #[cold]
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn exec_binop_cold_state(
        &mut self,
        regs: &mut RegSlice,
        code: &crate::bytecode::FnCode,
        cache_slot: usize,
        cache_entry: crate::bytecode::BinOpCacheEntry,
        dst: crate::bytecode::Reg,
        lhs: crate::bytecode::Reg,
        op: BinaryOp,
        rhs: crate::bytecode::Reg,
        num_locals: crate::bytecode::Reg,
    ) -> Result<Option<Rc<UserFunction>>> {
        use crate::bytecode::{BINOP_SPEC_THRESHOLD, BinOpCacheEntry};
        // `int ⊕ bool` arithmetic (`x + (k in s)`): same result as int-int, so it
        // runs before any cache warming and leaves the site's state untouched.
        if try_store_int_bool_arith(regs, dst, lhs, rhs, op) {
            return Ok(None);
        }
        // `item in d` / `item in s` on an exact dict or set (#3722): one
        // native probe, no operand clones. The site's cache state is left
        // as is, since membership never specializes.
        if let BinaryOp::In | BinaryOp::NotIn = op
            && let Some(found) = try_exact_membership(&regs[lhs as usize], &regs[rhs as usize])
        {
            regs[dst as usize] = Value::bool_(found == matches!(op, BinaryOp::In));
            return Ok(None);
        }
        // `a is b` / `a is not b` (#3917): direct identity comparison without
        // cloning operands or warming the arithmetic inline cache.  An unset
        // register still goes through `vm_read` so `UnboundLocalError` /
        // `NameError` diagnostics stay exact without touching `binop_cache`.
        if let BinaryOp::Is | BinaryOp::IsNot = op {
            let left = &regs[lhs as usize];
            let right = &regs[rhs as usize];
            if !left.is_unset() && !right.is_unset() {
                let identical = left.is_identical_to(right);
                regs[dst as usize] = Value::bool_(identical == matches!(op, BinaryOp::Is));
                return Ok(None);
            }
            let _ = vm_read(regs, lhs, num_locals)?;
            let _ = vm_read(regs, rhs, num_locals)?;
            unreachable!("at least one identity operand was unset");
        }
        // Exact `str % rhs` / `bytes % rhs` (#4123): printf formatting never
        // returns `NotImplemented` and never specializes the numeric/str binop
        // cache, so dispatch directly without cloning operands or running
        // `eval_binary`'s full operator switch.  An unset `rhs` falls through
        // to `vm_read` so `UnboundLocalError` / `NameError` stays exact.
        if op == BinaryOp::Mod {
            let left = &regs[lhs as usize];
            let right = &regs[rhs as usize];
            if !right.is_unset() {
                if let Some(fmt) = left.as_str() {
                    let res = self.str_printf_format(fmt, right)?;
                    regs[dst as usize] = res;
                    return Ok(None);
                }
                let bytes_res = if let ValueKind::Bytes(rc) = left.kind() {
                    Some(self.bytes_printf_format(rc, right, false)?)
                } else {
                    None
                };
                if let Some(res) = bytes_res {
                    regs[dst as usize] = res;
                    return Ok(None);
                }
            }
        }
        // User-class & native comparison operator dunder cache (#3572, #4075):
        // outlined so non-instance ops do not pay its stack/drop overhead.
        if regs[lhs as usize]
            .as_some()
            .is_some_and(|v| v.as_py_instance_rc().is_some())
        {
            match self.exec_binop_instance_cache(regs, code, cache_slot, dst, lhs, op, rhs)? {
                BinOpInstanceCacheOutcome::UserDunder(function) => return Ok(Some(function)),
                BinOpInstanceCacheOutcome::Handled => return Ok(None),
                BinOpInstanceCacheOutcome::Miss => {}
            }
        }
        match cache_entry {
            BinOpCacheEntry::Counting { tag, count } => {
                let observed = classify_binop_tag(&regs[lhs as usize], &regs[rhs as usize]);
                let new_entry = if observed == tag {
                    let new_count = count + 1;
                    if new_count >= BINOP_SPEC_THRESHOLD {
                        BinOpCacheEntry::Specialized(tag)
                    } else {
                        BinOpCacheEntry::Counting {
                            tag,
                            count: new_count,
                        }
                    }
                } else {
                    BinOpCacheEntry::Megamorphic
                };
                set_binop_cache(code, cache_slot, new_entry);
            }
            BinOpCacheEntry::Empty => {
                let observed = classify_binop_tag(&regs[lhs as usize], &regs[rhs as usize]);
                set_binop_cache(
                    code,
                    cache_slot,
                    BinOpCacheEntry::Counting {
                        tag: observed,
                        count: 1,
                    },
                );
            }
            // Megamorphic, Specialized(Int) (int_int_fast already missed on
            // overflow or unsupported op), and Specialized(Other) all keep
            // their current cache state and fall through to eval_binary.
            BinOpCacheEntry::Megamorphic | BinOpCacheEntry::Specialized(_) => {}
        }
        let l = vm_read(regs, lhs, num_locals)?;
        let r = vm_read(regs, rhs, num_locals)?;
        let cur_line = code.line_at(cache_slot);
        let pushed_line = cur_line != 0;
        if pushed_line {
            self.cold
                .call_site_lines
                .push((regs.non_null_ptr().as_ptr(), cur_line));
        }
        let result = self.eval_binary(l, op, r);
        if pushed_line {
            self.cold.call_site_lines.pop();
        }
        regs[dst as usize] = result?;
        Ok(None)
    }

    /// Full `Insn::BinOp` body: the unconditional int–int fast path followed by
    /// the specialized Float / NumMixed / Str inline-cache hit arms.  Cold
    /// cache-warming (`Empty` / `Counting`), deopt, and `eval_binary` fallbacks
    /// live out of line in `#[cold] #[inline(never)]` helpers (#3163).
    ///
    /// Returns the cached forward dunder when the left operand is a plain
    /// Python-class instance whose site's user-dunder cache hit (#3572); the
    /// operator is then *not* evaluated, and the dispatch loop runs that
    /// function on the call trampoline.
    #[inline(always)]
    // Hot-path VM instruction handler: the arg list is the decoded `BinOp`
    // operands (dst/lhs/op/rhs + regs/code/pc/num_locals). Bundling into a struct
    // would add an indirection on the dispatch loop's hottest path — do not refactor.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn exec_binop(
        &mut self,
        regs: &mut RegSlice,
        code: &crate::bytecode::FnCode,
        pc: usize,
        dst: crate::bytecode::Reg,
        lhs: crate::bytecode::Reg,
        op: BinaryOp,
        rhs: crate::bytecode::Reg,
        num_locals: crate::bytecode::Reg,
    ) -> Result<Option<Rc<UserFunction>>> {
        use crate::bytecode::{BinOpCacheEntry, BinopTypeTag};
        // Hot path: `as_int()` is a tagged-u64 check that bypasses `kind()`'s
        // scoped RefCell borrow for the List/Dict/Set kinds (#450).  Unlike
        // `Insn::Move` (where #441 showed the int specialization is a wash), the
        // BinOp fast path also short-circuits the entire `eval_binary` dispatch
        // for int–int ops, so the savings are real.  This check runs
        // unconditionally (no cache overhead) so int-int loops pay nothing.
        if let Some(a) = regs[lhs as usize].as_int()
            && let Some(b) = regs[rhs as usize].as_int()
            && try_store_int_int_fast(&mut regs[dst as usize], a, b, op)
        {
            return Ok(None);
        }
        // `a is b` / `a is not b` (#4109, #4248): identity needs no cache state,
        // so it runs before the `binop_cache` `RefCell` borrow and the cold-state
        // dispatch (an identity site never leaves `Empty`).  An unset operand
        // falls through; `exec_binop_cold_state` stays the single owner of the
        // `UnboundLocalError` / `NameError` diagnostics.
        if let BinaryOp::Is | BinaryOp::IsNot = op {
            let left = &regs[lhs as usize];
            let right = &regs[rhs as usize];
            if !left.is_unset() && !right.is_unset() {
                let identical = left.is_identical_to(right);
                let res = if op == BinaryOp::Is {
                    identical
                } else {
                    !identical
                };
                regs[dst as usize].set_bool(res);
                return Ok(None);
            }
        }
        // Adaptive inline cache for float / str specialisation.  Consulted after
        // the int fast path misses, so int-int code never pays cache-lookup
        // overhead.
        //
        // Deopt policy: only deopt (→ Megamorphic) on a *type* mismatch.
        // Edge-case values (e.g. div-by-zero in the Float path) fall through to
        // eval_binary while keeping the cache Specialized so subsequent calls
        // still hit the fast path.
        let cache_slot = pc - 1;
        let cache_entry = code
            .binop_cache
            .borrow()
            .get(cache_slot)
            .copied()
            .unwrap_or(BinOpCacheEntry::Empty);
        match cache_entry {
            BinOpCacheEntry::Specialized(BinopTypeTag::Float) => {
                let lv = &regs[lhs as usize];
                let rv = &regs[rhs as usize];
                if lv.is_float() && rv.is_float() {
                    let a = lv.as_float_raw();
                    let b = rv.as_float_raw();
                    if let Some(result) = float_float_fast(a, b, op) {
                        regs[dst as usize] = result;
                        return Ok(None);
                    }
                    // Fast path returned None (e.g. div-by-zero, unsupported
                    // op): site is still Float/Float, so keep the Specialized
                    // state and fall through to eval_binary for this edge case.
                    return self
                        .exec_binop_eval_slow(regs, code, cache_slot, dst, lhs, op, rhs, num_locals)
                        .map(|()| None);
                }
                // Actual type mismatch: deopt to Megamorphic.
                self.exec_binop_deopt_slow(regs, code, cache_slot, dst, lhs, op, rhs, num_locals)
                    .map(|()| None)
            }
            BinOpCacheEntry::Specialized(BinopTypeTag::NumMixed) => {
                let lv = &regs[lhs as usize];
                let rv = &regs[rhs as usize];
                // Still one int/bool + one float?
                if (lv.is_float() && rv.as_int().is_some())
                    || (lv.as_int().is_some() && rv.is_float())
                {
                    if let Some(result) = num_mixed_fast(lv, rv, op) {
                        regs[dst as usize] = result;
                        return Ok(None);
                    }
                    // Unsupported op (comparison / Pow) or a div-by-zero edge:
                    // site is still mixed-numeric, so keep Specialized and fall
                    // through to eval_binary for this invocation.
                    return self
                        .exec_binop_eval_slow(regs, code, cache_slot, dst, lhs, op, rhs, num_locals)
                        .map(|()| None);
                }
                // Actual type mismatch: deopt to Megamorphic.
                self.exec_binop_deopt_slow(regs, code, cache_slot, dst, lhs, op, rhs, num_locals)
                    .map(|()| None)
            }
            BinOpCacheEntry::Specialized(BinopTypeTag::Str) => {
                let lv = &regs[lhs as usize];
                let rv = &regs[rhs as usize];
                if lv.is_str() && rv.is_str() {
                    let a = lv.as_str().unwrap();
                    let b = rv.as_str().unwrap();
                    if let Some(result) = str_str_fast(a, b, op) {
                        regs[dst as usize] = result;
                        return Ok(None);
                    }
                    // Unsupported op for str (e.g. str * str): keep Specialized,
                    // fall through to eval_binary which will raise the proper
                    // TypeError.
                    return self
                        .exec_binop_eval_slow(regs, code, cache_slot, dst, lhs, op, rhs, num_locals)
                        .map(|()| None);
                }
                // Type mismatch: deopt.
                self.exec_binop_deopt_slow(regs, code, cache_slot, dst, lhs, op, rhs, num_locals)
                    .map(|()| None)
            }
            other => self.exec_binop_cold_state(
                regs, code, cache_slot, other, dst, lhs, op, rhs, num_locals,
            ),
        }
    }

    /// Cold fallback for invoking a cached `@property` getter natively when the
    /// call trampoline declines (e.g. active trace/profile hook, generator
    /// getter, non-plain arity, `self_bind`, or `exec_get_attr` invoked outside
    /// the VM dispatch loop).
    #[cold]
    #[inline(never)]
    pub(super) fn call_property_getter_slow(
        &mut self,
        fget: Rc<pyrust_core::UserFunction>,
        receiver: Value,
        regs_ptr: *mut Value,
        cur_line: u32,
    ) -> Result<Value> {
        let pushed_line = cur_line != 0;
        if pushed_line {
            self.cold.call_site_lines.push((regs_ptr, cur_line));
        }
        let result = self.call_user_function_expanded(
            fget,
            &[ExpandedCallArg {
                name: None,
                value: receiver,
            }],
            &[],
        );
        if pushed_line {
            self.cold.call_site_lines.pop();
        }
        result
    }

    /// Full `Insn::GetAttr` body: the InstanceAttr / ClassAttr inline-cache hit
    /// path followed by the slow-path `get_attr` call + cache fill / invalidation.
    /// The cache machinery (#1912, epoch/version guards #2102/#2108) is verbatim.
    ///
    /// Returns `Ok(Some((fget, receiver)))` on a cached plain `@property` hit
    /// (#3825) so the dispatch loop can run `fget` on the call trampoline.
    #[inline(always)]
    // Hot-path VM instruction handler: the arg list is the decoded `GetAttr`
    // operands (dst/obj/name_idx + regs/code/pc/num_locals) feeding the inline
    // attribute cache; do not bundle into a struct on this dispatch-loop path.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn exec_get_attr_or_property(
        &mut self,
        regs: &mut RegSlice,
        code: &crate::bytecode::FnCode,
        pc: usize,
        dst: crate::bytecode::Reg,
        obj: crate::bytecode::Reg,
        name_idx: u16,
        num_locals: crate::bytecode::Reg,
    ) -> Result<Option<(Rc<pyrust_core::UserFunction>, Value)>> {
        use crate::bytecode::AttrCacheEntry;
        use pyrust_core::UserFunctionKind;

        // Inline cache fast path: only for PyInstance objects.  Properties,
        // __class__, __dict__, cached_property, and megamorphic sites all fall
        // through to the slow path.
        enum AttrFastResult {
            Hit(Value),
            /// Plain `@property` getter hit (#3382): the cache borrow must be
            /// released before `fget` runs, because the getter may re-enter code
            /// that fills or invalidates this very cache.
            Property(Rc<pyrust_core::UserFunction>, Value),
            /// Out-of-line cold cache variants (`PolyAttr`,
            /// `NativePropertyGet`, `TupleItem`, `NativeClassMethod`,
            /// `ModuleAttr`), keeping hot `InstanceAttr` / `ClassObjAttr`
            /// compact in `run_bytecode_inner_impl` (#4377).
            Cold,
            Miss,
        }
        let fast = {
            let cache = code.attr_cache.borrow();
            match cache.get(pc - 1) {
                // Instance-attribute read cache (#1912, #4377): the name has no
                // data-descriptor shadow on the class, so the instance __dict__
                // takes priority.  Probe it directly via the pre-interned key,
                // skipping `code.names` lookup and bytewise `&str` compare on
                // cache hits.
                Some(AttrCacheEntry::InstanceAttr { entry }) => {
                    if let Some(inst_rc) = regs[obj as usize].as_py_instance_rc() {
                        let inst = inst_rc.borrow();
                        if Rc::as_ptr(&inst.class) == entry.class_ptr.as_ptr()
                            && pyrust_core::class_cache_stamp_matches(
                                inst.class.borrow().mutation_version.get(),
                                entry.class_version,
                                entry.epoch,
                            )
                        {
                            match inst.attrs.get_hinted_keyed(
                                &entry.key,
                                entry.key_interned,
                                &entry.index_hint,
                            ) {
                                Some(v) => AttrFastResult::Hit(v.clone_inline_fast()),
                                // Not in the instance dict — fall to the slow
                                // path (method / non-data descriptor /
                                // __getattr__ / AttributeError).
                                None => AttrFastResult::Miss,
                            }
                        } else {
                            AttrFastResult::Miss
                        }
                    } else {
                        AttrFastResult::Miss
                    }
                }
                // `__slots__` slot read (#2207): probe the physically separate
                // slot backing directly, exactly as `member_descriptor.__get__`
                // does. An unset slot falls through so the descriptor raises
                // the proper `AttributeError` (and any `__getattr__` runs).
                Some(AttrCacheEntry::SlotAttr(entry)) => {
                    if let Some(inst_rc) = regs[obj as usize].as_py_instance_rc() {
                        let inst = inst_rc.borrow();
                        if Rc::as_ptr(&inst.class) == entry.class_ptr.as_ptr()
                            && pyrust_core::class_cache_stamp_matches(
                                inst.class.borrow().mutation_version.get(),
                                entry.class_version,
                                entry.epoch,
                            )
                        {
                            let value = match &entry.storage {
                                crate::bytecode::SlotAttrStorage::Member(slot_id) => {
                                    // Unset slot — slow path raises AttributeError.
                                    inst.attrs.get_member_slot(*slot_id).cloned()
                                }
                                // Built-in exception native field (#3915).
                                crate::bytecode::SlotAttrStorage::Native(slot) => {
                                    native_slot_cache_read(&inst.attrs, slot)
                                }
                            };
                            value.map_or(AttrFastResult::Miss, AttrFastResult::Hit)
                        } else {
                            AttrFastResult::Miss
                        }
                    } else {
                        AttrFastResult::Miss
                    }
                }
                // Class-object attribute read (#3568, #4204): `Cls.name` where
                // the name resolves to a plain value / `Regular` function
                // through the class MRO and the metaclass is plain `type`.
                // Kept ahead of colder descriptor arms, matching `Opaque::PyClass`
                // directly without `Value::kind()` and verifying the class
                // pointer before borrowing `RefCell<PyClass>`.
                Some(AttrCacheEntry::ClassObjAttr(entry)) => {
                    if let Some(pyrust_core::Opaque::PyClass(class)) =
                        regs[obj as usize].as_some().and_then(Value::as_opaque)
                        && Rc::as_ptr(class) == entry.class_ptr.as_ptr()
                    {
                        let valid = {
                            let borrowed = class.borrow();
                            pyrust_core::class_cache_stamp_matches(
                                borrowed.mutation_version.get(),
                                entry.class_version,
                                entry.epoch,
                            ) && crate::bytecode::class_metaclass_ptr(&borrowed)
                                == entry.metaclass_ptr
                        };
                        if valid {
                            if !entry.inline_immediate.is_unset() {
                                AttrFastResult::Hit(entry.inline_immediate.clone_inline_fast())
                            } else {
                                entry
                                    .value
                                    .upgrade()
                                    .map_or(AttrFastResult::Miss, AttrFastResult::Hit)
                            }
                        } else {
                            AttrFastResult::Miss
                        }
                    } else {
                        AttrFastResult::Miss
                    }
                }
                // Class attribute read on an instance (`inst.attr` where `attr`
                // resolves on the class rather than the instance __dict__):
                // kept ahead of colder descriptor arms (`TupleItem`,
                // `NativeClassMethod`, `ModuleAttr`) and upgrades `entry.value`
                // once so plain non-function class attrs resolve in a single
                // `WeakValueCache` probe (#4241).
                Some(AttrCacheEntry::ClassAttr(entry)) => {
                    let obj_val = &regs[obj as usize];
                    if let Some(inst_rc) = obj_val.as_py_instance_rc() {
                        let hit = {
                            let inst = inst_rc.borrow();
                            // If name_idx is somehow out of range (bytecode
                            // invariant violation), treat as a shadow present —
                            // forces slow path.
                            Rc::as_ptr(&inst.class) == entry.class_ptr.as_ptr()
                                && (inst.attrs.is_empty()
                                    || code
                                        .names
                                        .get(name_idx as usize)
                                        .is_some_and(|n| !inst.attrs.contains_key(n.as_str())))
                                && pyrust_core::class_cache_stamp_matches(
                                    inst.class.borrow().mutation_version.get(),
                                    entry.class_version,
                                    entry.epoch,
                                )
                        };
                        if hit {
                            match entry.value.upgrade() {
                                Some(unbound_val) => {
                                    if let Some(pyrust_core::Opaque::UserFunction(f)) =
                                        unbound_val.as_some().and_then(Value::as_opaque)
                                    {
                                        if matches!(f.kind, UserFunctionKind::Regular) {
                                            let f = Rc::clone(f);
                                            drop(unbound_val);
                                            AttrFastResult::Hit(Value::bound_method_from_value(
                                                f,
                                                obj_val.clone(),
                                            ))
                                        } else {
                                            let bound = bind_class_attr_special_fn(
                                                unbound_val,
                                                &entry.class_ptr,
                                                inst_rc,
                                            );
                                            if bound.is_unset() {
                                                AttrFastResult::Miss
                                            } else {
                                                AttrFastResult::Hit(bound)
                                            }
                                        }
                                    } else {
                                        AttrFastResult::Hit(unbound_val)
                                    }
                                }
                                None => AttrFastResult::Miss,
                            }
                        } else {
                            AttrFastResult::Miss
                        }
                    } else {
                        AttrFastResult::Miss
                    }
                }
                // Plain `@property` read (#3382 / #3825 / #4228): validated by
                // `try_property_get_hit`, serving trivial `SelfAttr` /
                // `ReturnNone` getters inline and handing general getters back
                // to the dispatch loop so `fget` runs on the call trampoline.
                Some(AttrCacheEntry::PropertyGet(entry)) => {
                    match try_property_get_hit(self, regs, entry, obj) {
                        Some(PropertyGetHit::Inline(val)) => AttrFastResult::Hit(val),
                        Some(PropertyGetHit::Call(fget, receiver)) => {
                            AttrFastResult::Property(fget, receiver)
                        }
                        None => AttrFastResult::Miss,
                    }
                }
                // Cold cache variants outlined into `try_exec_get_attr_cold_cache`
                // so `run_bytecode_inner_impl` stays smaller (#4377).
                Some(
                    AttrCacheEntry::PolyAttr(_)
                    | AttrCacheEntry::NativePropertyGet(_)
                    | AttrCacheEntry::TupleItem(_)
                    | AttrCacheEntry::NativeClassMethod(_)
                    | AttrCacheEntry::ModuleAttr(_),
                ) => AttrFastResult::Cold,
                _ => AttrFastResult::Miss,
            }
        };
        match fast {
            AttrFastResult::Hit(result) => {
                regs[dst as usize].assign_fast(result);
                return Ok(None);
            }
            AttrFastResult::Property(fget, receiver) => return Ok(Some((fget, receiver))),
            AttrFastResult::Cold => {
                if self.try_exec_get_attr_cold_cache(regs, code, pc, dst, obj, name_idx)? {
                    return Ok(None);
                }
            }
            AttrFastResult::Miss => {}
        }
        let name = code.names.get(name_idx as usize).ok_or_else(|| {
            PyError::runtime(format!(
                "bytecode error: name index {} out of range (pool size {})",
                name_idx,
                code.names.len()
            ))
        })?;
        let obj_val = vm_read(regs, obj, num_locals)?;
        // A frame object's live `f_lineno` / `f_lasti` are those of the
        // instruction reading them (G12, #4049).
        if obj_val.is_builtin_object() {
            Self::publish_frame_line_for_attr(&obj_val, name.as_ref(), code, pc - 1);
        }
        let cur_line = code.line_at(pc - 1);
        let pushed_line = cur_line != 0;
        if pushed_line {
            self.cold
                .call_site_lines
                .push((regs.non_null_ptr().as_ptr(), cur_line));
        }
        let result = self.get_attr(&obj_val, name);
        if pushed_line {
            self.cold.call_site_lines.pop();
        }
        let result = result?;
        regs[dst as usize] = result;
        // Fill the cache after the slow path.  `fill_get_attr_cache` is
        // `#[inline(always)]`, so this is byte-identical to the old
        // inline `vm.rs` fill — a `#[cold]` out-of-line split was
        // measured to *regress* the bound-method hot path by ~6% (it
        // perturbed LLVM's codegen of the hot ClassAttr arm).
        fill_get_attr_cache(code, pc, name, &obj_val);
        Ok(None)
    }

    /// Out-of-line probe/dispatch for colder `GetAttr` inline-cache variants
    /// (`PolyAttr`, `NativePropertyGet`, `TupleItem`, `NativeClassMethod`,
    /// `ModuleAttr`), keeping `run_bytecode_inner_impl` compact so
    /// `InstanceAttr` and `ClassObjAttr` stay hot in I-cache (#4377).
    ///
    /// Returns `Ok(true)` when the cache entry satisfied the load and wrote
    /// `regs[dst]`, or `Ok(false)` on a miss (after resetting a stale
    /// `ModuleAttr` entry to `Empty` when applicable).
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn try_exec_get_attr_cold_cache(
        &mut self,
        regs: &mut RegSlice,
        code: &crate::bytecode::FnCode,
        pc: usize,
        dst: crate::bytecode::Reg,
        obj: crate::bytecode::Reg,
        name_idx: u16,
    ) -> Result<bool> {
        use crate::bytecode::AttrCacheEntry;

        enum ColdAttrResult {
            Hit(Value),
            NativeProperty(crate::builtin_registry::BuiltinDispatchFn, Value),
            ResetModuleEmpty,
            Miss,
        }

        let cold = {
            let cache = code.attr_cache.borrow();
            match cache.get(pc - 1) {
                Some(AttrCacheEntry::PolyAttr(poly)) => {
                    if let Some(inst_rc) = regs[obj as usize].as_py_instance_rc() {
                        let inst = inst_rc.borrow();
                        let shape = poly.shape_for(Rc::as_ptr(&inst.class)).filter(|shape| {
                            pyrust_core::class_cache_stamp_matches(
                                inst.class.borrow().mutation_version.get(),
                                shape.class_version,
                                shape.epoch,
                            )
                        });
                        let value = match shape.map(|shape| &shape.storage) {
                            Some(crate::bytecode::PolyAttrStorage::Dict(index_hint)) => code
                                .names
                                .get(name_idx as usize)
                                .and_then(|n| inst.attrs.get_hinted(n, index_hint))
                                .cloned(),
                            Some(crate::bytecode::PolyAttrStorage::Slot(slot_id)) => {
                                inst.attrs.get_member_slot(*slot_id).cloned()
                            }
                            Some(crate::bytecode::PolyAttrStorage::Native(slot)) => {
                                native_slot_cache_read(&inst.attrs, slot)
                            }
                            None => None,
                        };
                        value.map_or(ColdAttrResult::Miss, ColdAttrResult::Hit)
                    } else {
                        ColdAttrResult::Miss
                    }
                }
                Some(entry @ AttrCacheEntry::NativePropertyGet(_)) => {
                    if self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS == 0
                        && let Some(dispatch) =
                            try_native_property_get_hit(entry, &regs[obj as usize])
                    {
                        ColdAttrResult::NativeProperty(dispatch, regs[obj as usize].clone())
                    } else {
                        ColdAttrResult::Miss
                    }
                }
                Some(AttrCacheEntry::TupleItem(entry)) => {
                    let val = try_tuple_item_attr_hit(entry, &regs[obj as usize]);
                    if val.is_unset() {
                        ColdAttrResult::Miss
                    } else {
                        ColdAttrResult::Hit(val)
                    }
                }
                Some(AttrCacheEntry::NativeClassMethod(entry)) => {
                    let val = try_native_class_method_attr_hit(entry, &regs[obj as usize]);
                    if val.is_unset() {
                        ColdAttrResult::Miss
                    } else {
                        ColdAttrResult::Hit(val)
                    }
                }
                Some(AttrCacheEntry::ModuleAttr(entry)) => {
                    if let Some(pyrust_core::Opaque::PyModule(module)) =
                        regs[obj as usize].as_some().and_then(Value::as_opaque)
                    {
                        let borrowed = module.borrow();
                        let same_provider =
                            entry.provider.same_provider(borrowed.mutation_state_ref());
                        let version_ok =
                            same_provider && entry.provider.matches_cache_version(entry.version);
                        drop(borrowed);
                        if version_ok {
                            entry
                                .callee
                                .upgrade()
                                .map_or(ColdAttrResult::ResetModuleEmpty, ColdAttrResult::Hit)
                        } else if same_provider {
                            ColdAttrResult::ResetModuleEmpty
                        } else {
                            ColdAttrResult::Miss
                        }
                    } else {
                        ColdAttrResult::Miss
                    }
                }
                _ => ColdAttrResult::Miss,
            }
        };

        match cold {
            ColdAttrResult::Hit(result) => {
                regs[dst as usize].assign_fast(result);
                Ok(true)
            }
            ColdAttrResult::NativeProperty(dispatch, receiver) => {
                regs[dst as usize] = dispatch(
                    self,
                    &[ExpandedCallArg {
                        name: None,
                        value: receiver,
                    }],
                )?;
                Ok(true)
            }
            ColdAttrResult::ResetModuleEmpty => {
                Self::reset_module_attr_cache_empty(code, pc - 1);
                Ok(false)
            }
            ColdAttrResult::Miss => Ok(false),
        }
    }

    /// Synchronous `Insn::GetAttr` helper for non-trampoline call sites (e.g.
    /// `exec_get_attr_for_with`).
    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn exec_get_attr(
        &mut self,
        regs: &mut RegSlice,
        code: &crate::bytecode::FnCode,
        pc: usize,
        dst: crate::bytecode::Reg,
        obj: crate::bytecode::Reg,
        name_idx: u16,
        num_locals: crate::bytecode::Reg,
    ) -> Result<()> {
        if let Some((fget, receiver)) =
            self.exec_get_attr_or_property(regs, code, pc, dst, obj, name_idx, num_locals)?
        {
            regs[dst as usize] = self.call_property_getter_slow(
                fget,
                receiver,
                regs.non_null_ptr().as_ptr(),
                code.line_at(pc - 1),
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod identity_binop_fast_tests {
    use super::{BinaryOp, Interpreter, RegSlice, Value};
    use crate::bytecode::{BinOpCacheEntry, FnCode, Insn};

    fn binop_code(op: BinaryOp) -> FnCode {
        FnCode {
            insns: vec![Insn::BinOp(2, 0, op, 1)],
            descs: Vec::new(),
            filename: std::sync::Arc::from("<test>"),
            qualname: std::sync::Arc::from("<test>"),
            lineno_table: crate::bytecode::LinenoTable::empty(),
            col_table: crate::bytecode::ColTable::empty(),
            first_lineno: 0,
            consts: vec![],
            names: vec![],
            num_regs: 3,
            num_iters: 0,
            num_locals: 2,
            fn_protos: vec![],
            cell_slots: smallvec::smallvec![],
            own_cell_count: 0,
            free_var_candidates: std::cell::OnceCell::new(),
            is_generator: false,
            is_coroutine: false,
            is_class_method: false,
            is_function_scope: false,
            is_nested: false,
            is_inlined_comp: false,
            comp_enclosing_locals: None,
            attr_cache: std::cell::RefCell::new(crate::bytecode::SiteCache::new()),
            global_cache: std::cell::RefCell::new(Vec::new()),
            global_store_cache: std::cell::RefCell::new(Vec::new()),
            global_cache_interest_masks: Vec::new(),
            binop_cache: std::cell::RefCell::new(Vec::new()),
            kwcall_cache: std::cell::RefCell::new(crate::bytecode::SparsePcCache::new()),
            fmt_spec_cache: std::cell::RefCell::new(crate::bytecode::SparsePcCache::new()),
            call_builtin_cache: std::cell::RefCell::new(crate::bytecode::SiteCache::new()),
            builtin_method_cache: std::cell::RefCell::new(crate::bytecode::SiteCache::new()),
            user_dunder_cache: std::cell::RefCell::new(crate::bytecode::SiteCache::new()),
            super_method_cache: std::cell::RefCell::new(crate::bytecode::SparsePcCache::new()),
            cached_code_object: std::cell::RefCell::new(None),
            exc_table: Vec::new(),
            has_exc_handlers: false,
            dead_temps: Default::default(),
        }
    }

    fn run_binop_identity(
        interp: &mut Interpreter,
        code: &FnCode,
        lhs: Value,
        op: BinaryOp,
        rhs: Value,
    ) -> crate::interpreter::Result<bool> {
        let mut slots = vec![lhs, rhs, Value::none()];
        // SAFETY: `slots` outlives `regs` and is not otherwise accessed.
        let mut regs = unsafe { RegSlice::from_raw(slots.as_mut_ptr(), slots.len()) };
        let dunder = interp.exec_binop(&mut regs, code, 1, 2, 0, op, 1, 2)?;
        assert!(dunder.is_none(), "identity never dispatches a user dunder");
        assert!(slots[2].is_bool());
        Ok(slots[2].as_bool())
    }

    #[test]
    fn binop_identity_fast_arm_handles_values_and_leaves_cache_empty() {
        let mut interp = Interpreter::default();
        let is_code = binop_code(BinaryOp::Is);
        let is_not_code = binop_code(BinaryOp::IsNot);

        let list_a = Value::list(vec![Value::int(1)]);
        let list_b = Value::list(vec![Value::int(1)]);
        let nan_a = Value::float(f64::NAN);
        let nan_b = Value::float(f64::NAN);
        let ve_rc = crate::interpreter::lookup_exc_class("ValueError").unwrap();
        let te_rc = crate::interpreter::lookup_exc_class("TypeError").unwrap();
        // Two separate `Value::py_class` opaque allocations wrapping the same `Rc<PyClass>`,
        // matching two separate `type(x)` calls.
        let ve_cls_a = Value::py_class(std::rc::Rc::clone(&ve_rc));
        let ve_cls_b = Value::py_class(ve_rc);
        let te_cls = Value::py_class(te_rc);

        let cases = [
            (Value::none(), Value::none(), true),
            (Value::none(), Value::bool_(false), false),
            (Value::bool_(true), Value::int(1), false),
            (Value::int(7), Value::int(7), true),
            (Value::float(0.0), Value::float(-0.0), false),
            (nan_a.clone(), nan_a.clone(), true),
            (nan_a, nan_b, false),
            (list_a.clone(), list_a.clone(), true),
            (list_a, list_b, false),
            (ve_cls_a.clone(), ve_cls_b, true),
            (ve_cls_a, te_cls, false),
        ];

        for (lhs, rhs, expected) in cases {
            assert_eq!(
                run_binop_identity(
                    &mut interp,
                    &is_code,
                    lhs.clone(),
                    BinaryOp::Is,
                    rhs.clone()
                )
                .unwrap(),
                expected
            );
            assert_eq!(
                run_binop_identity(&mut interp, &is_not_code, lhs, BinaryOp::IsNot, rhs).unwrap(),
                !expected
            );
        }

        // Neither `is` nor `is not` should warm or allocate binop_cache entries.
        assert!(
            is_code
                .binop_cache
                .borrow()
                .iter()
                .all(|e| matches!(e, BinOpCacheEntry::Empty))
        );
        assert!(
            is_not_code
                .binop_cache
                .borrow()
                .iter()
                .all(|e| matches!(e, BinOpCacheEntry::Empty))
        );
    }

    #[test]
    fn binop_identity_fast_arm_preserves_dst_aliasing_and_unset_errors() {
        let mut interp = Interpreter::default();
        let code = binop_code(BinaryOp::Is);

        // `dst == lhs` aliasing must compute identity before overwriting `regs[dst]`.
        let list = Value::list(vec![Value::int(1)]);
        let mut slots = vec![list.clone(), list, Value::none()];
        // SAFETY: `slots` outlives `regs` and is not otherwise accessed.
        let mut regs = unsafe { RegSlice::from_raw(slots.as_mut_ptr(), slots.len()) };
        let dunder = interp
            .exec_binop(&mut regs, &code, 1, 0, 0, BinaryOp::Is, 1, 2)
            .unwrap();
        assert!(dunder.is_none());
        assert!(slots[0].is_bool() && slots[0].as_bool());

        // Unset local LHS and RHS in `exec_binop_cold_state` still route through
        // `vm_read` and raise NameError (local < num_locals) or internal temp error.
        let mut run_cold =
            |lhs: Value, op: BinaryOp, rhs: Value, num_locals: crate::bytecode::Reg| {
                let mut slots = vec![lhs, rhs, Value::none()];
                // SAFETY: `slots` outlives `regs` and is not otherwise accessed.
                let mut regs = unsafe { RegSlice::from_raw(slots.as_mut_ptr(), slots.len()) };
                interp.exec_binop_cold_state(
                    &mut regs,
                    &code,
                    0,
                    BinOpCacheEntry::Empty,
                    2,
                    0,
                    op,
                    1,
                    num_locals,
                )
            };
        let err_lhs = run_cold(Value::unset(), BinaryOp::Is, Value::none(), 2).unwrap_err();
        assert!(
            err_lhs
                .to_string()
                .contains("local variable referenced before assignment"),
            "unexpected lhs error: {err_lhs}"
        );
        let err_rhs = run_cold(Value::none(), BinaryOp::IsNot, Value::unset(), 2).unwrap_err();
        assert!(
            err_rhs
                .to_string()
                .contains("local variable referenced before assignment"),
            "unexpected rhs error: {err_rhs}"
        );
        let err_temp = run_cold(Value::unset(), BinaryOp::Is, Value::none(), 0).unwrap_err();
        assert!(
            err_temp
                .to_string()
                .contains("internal: temp register read before write"),
            "unexpected temp error: {err_temp}"
        );
    }
}
