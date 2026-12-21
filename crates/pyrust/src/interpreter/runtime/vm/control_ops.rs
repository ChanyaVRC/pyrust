// Exception-handling, comparison slow-path, and coroutine/yield-from opcode
// helpers extracted out of the hot VM dispatch loop.

/// Outcome of executing a cold VM instruction out of line.
enum ColdInsnOutcome {
    Continue,
    Jump(i32),
    YieldFrom {
        yielded: Value,
        sent_reg: crate::bytecode::Reg,
    },
    /// Zero-alloc fast exit from a trampolined `ForIter` `__next__` frame on
    /// bare `raise StopIteration` with no local handler and no frame hooks
    /// (#4221).
    ForIterStopIter,
}

/// Compute a validated relative jump target PC.
#[inline(always)]
fn vm_jump_pc(pc: usize, offset: i32, code: &crate::bytecode::FnCode) -> Result<usize> {
    let insns_len = code.insns.len();
    let new_pc = pc as i64 + offset as i64;
    if new_pc < 0 || new_pc as usize > insns_len {
        pyrust_core::set_current_vm_line(code.line_at(pc.wrapping_sub(1)));
        return Err(PyError::runtime(format!(
            "internal error: jump to invalid PC {} (insns len {})",
            new_pc, insns_len
        )));
    }
    Ok(new_pc as usize)
}

/// The innermost handler of `code` covering the instruction at `insn_pc`, as
/// recorded in [`ExcSavedState::covering_handler`]: the zero-cost table entry,
/// or the dynamic handler stack's top on the table-less fallback path.
#[inline]
fn vm_covering_handler(
    code: &crate::bytecode::FnCode,
    exc_handlers: &ExcHandlersBuf,
    insn_pc: usize,
) -> u32 {
    if code.exc_table.is_empty() {
        exc_handlers
            .last()
            .map_or(crate::bytecode::EXC_NO_HANDLER, |&h| h as u32)
    } else {
        code.exc_table
            .get(insn_pc)
            .copied()
            .unwrap_or(crate::bytecode::EXC_NO_HANDLER)
    }
}

#[cold]
#[inline(never)]
fn vm_oob_pc_err(pc: usize, code: &crate::bytecode::FnCode) -> PyError {
    pyrust_core::set_current_vm_line(code.line_at(pc.wrapping_sub(1)));
    PyError::runtime(format!(
        "internal error: PC {} out of bounds (insns len {})",
        pc,
        code.insns.len()
    ))
}

#[cold]
#[inline(never)]
fn vm_cell_unbound_err(code: &crate::bytecode::FnCode, cell_idx: u16) -> PyError {
    let meta = code.cell_slots[cell_idx as usize];
    unbound_binding_error(meta.name.as_str(), meta.is_free_error)
}

/// Outcome of advancing a `ForIter` user-defined iterator fallback.
enum ForIterUserOutcome {
    Item(Value),
    Exhausted,
}

/// A `for` loop's `__next__` raised `StopIteration`: the loop ends and the
/// exception is dropped unseen, together with the traceback frames its unwind
/// recorded through Python frames, which would otherwise leak into the next
/// unrelated exception's traceback (#3682, #3719), while preserving any outer
/// captured frames that existed before the step.
#[cold]
fn for_iter_exhausted(
    error: PyError,
    saved_frames: Option<Vec<pyrust_core::FrameInfo>>,
) -> ForIterUserOutcome {
    drop(error);
    pyrust_core::restore_captured_error_frames(saved_frames);
    ForIterUserOutcome::Exhausted
}

/// Is `expected` reached from `class` through `base` links of classes with a
/// single base (`class` itself included)?  Borrows instead of cloning the
/// links; a class with extra bases ends the walk with `false`, leaving the C3
/// answer to `class_is_subclass_of` (#3827).
fn single_base_chain_contains(
    class: &Rc<RefCell<PyClass>>,
    expected: &Rc<RefCell<PyClass>>,
) -> bool {
    if Rc::ptr_eq(class, expected) {
        return true;
    }
    let borrowed = class.borrow();
    if !borrowed.extra_bases.is_empty() {
        return false;
    }
    borrowed
        .base
        .as_ref()
        .is_some_and(|base| single_base_chain_contains(base, expected))
}

/// Outcome of advancing a `yield from` sub-iterator by one step.
enum YieldFromStep {
    Yielded(Value),
    Completed(Value),
}

impl Interpreter {
    /// Step a `for` loop over an [`IterState::PlainGenerator`] slot (#4133):
    /// attempts single-borrow trampoline entry directly and falls back out of
    /// line only when hooks are armed, the consumer has dynamic `exc_handlers`,
    /// or the generator itself is ineligible / re-entrantly running.
    #[inline(never)]
    fn exec_for_iter_plain_gen(
        &mut self,
        dst: crate::bytecode::Reg,
        slot: u8,
        exit_pc: usize,
        st: &mut UnwindState,
    ) -> Result<()> {
        let state_rc = match st.iters[slot as usize].as_ref() {
            Some(IterState::PlainGenerator(cell)) => Rc::clone(cell),
            _ => unreachable!("exec_for_iter_plain_gen only called for IterState::PlainGenerator"),
        };
        match self.vm_try_enter_gen_drive_impl(state_rc, None, Value::unset(), dst, exit_pc, st)? {
            GenDriveEnter::Entered => Ok(()),
            GenDriveEnter::Exhausted => {
                *st.pc = exit_pc;
                Ok(())
            }
            GenDriveEnter::Fallback(state_rc) => {
                self.exec_for_iter_plain_gen_fallback(state_rc, dst, exit_pc, st)
            }
        }
    }

    #[cold]
    #[inline(never)]
    fn exec_for_iter_plain_gen_fallback(
        &mut self,
        state_rc: Rc<GeneratorCell>,
        dst: crate::bytecode::Reg,
        exit_pc: usize,
        st: &mut UnwindState,
    ) -> Result<()> {
        if self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS != 0 {
            let gen_val = Value::generator_shared(state_rc);
            match self.try_call_next(&gen_val)? {
                Some(value) => st.regs[dst as usize] = value,
                None => *st.pc = exit_pc,
            }
            return Ok(());
        }
        let saved = pyrust_core::take_captured_error_frames();
        match self.advance_generator_backed_iterator(&state_rc) {
            Ok(value) => {
                if saved.is_some() {
                    pyrust_core::restore_captured_error_frames(saved);
                }
                st.regs[dst as usize] = value;
                Ok(())
            }
            Err(error) if is_stop_iteration_error(&error) => {
                let _ = for_iter_exhausted(error, saved);
                *st.pc = exit_pc;
                Ok(())
            }
            Err(error) => Err(error),
        }
    }

    /// Combined out-of-line step for `Insn::ForIter` on an
    /// [`IterState::UserDefined`] iterator (#3682, streamlined in #4167).
    ///
    /// Resolves a plain Python `__next__` and moves `Rc<UserFunction>` straight
    /// into [`Self::vm_tramp_try_method_owned`] in a single out-of-line call
    /// (cutting one `#[inline(never)]` hop and one `Rc` clone/drop pair per
    /// element). Loop-free `__next__` frames leave `parked_iter_slots` as
    /// `NO_PARKED_ITER_SLOTS` so normal returns take the inline return path in
    /// `vm_tramp_return` without bouncing through `vm_tramp_dunder_return`.
    #[inline(never)]
    fn exec_for_iter_user_step(
        &mut self,
        dst: crate::bytecode::Reg,
        slot: u8,
        exit_pc: usize,
        st: &mut UnwindState,
    ) -> Result<()> {
        let slot = slot as usize;
        let Some(IterState::UserDefined(iterator)) = st.iters[slot].as_ref() else {
            unreachable!("only user iterators bypass the fast-state step");
        };
        if self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS != 0 {
            let iter_val = iterator.clone();
            match self.try_call_next(&iter_val)? {
                Some(value) => st.regs[dst as usize] = value,
                None => *st.pc = exit_pc,
            }
            return Ok(());
        }
        if st.iter_next_cache.len() <= slot {
            st.iter_next_cache.resize(slot + 1, None);
        }
        if let Some(function) = crate::interpreter::iteration::loop_iterator_plain_next(
            iterator,
            &mut st.iter_next_cache[slot],
        ) {
            debug_assert_eq!(dst & TRAMP_DST_SPECIAL_RETURN, 0);
            let recv = iterator.clone();
            match self.vm_tramp_try_method_owned(
                dst | TRAMP_DST_FOR_ITER_NEXT,
                function,
                recv,
                0,
                0,
                st,
            )? {
                TrampEnter::Entered => return Ok(()),
                TrampEnter::Fallback(()) => {}
                // The recursion limit, raised at the `ForIter` as the native
                // `__next__` call would have raised it.
                TrampEnter::UnwindErr(error) | TrampEnter::VmErr(error) => return Err(error),
            }
        }
        let Some(IterState::UserDefined(iterator)) = st.iters[slot].as_ref() else {
            unreachable!("the trampoline declined without touching the slot");
        };
        match self.exec_for_iter_generic(iterator, &mut st.iter_next_cache[slot])? {
            ForIterUserOutcome::Item(value) => st.regs[dst as usize] = value,
            ForIterUserOutcome::Exhausted => *st.pc = exit_pc,
        }
        Ok(())
    }

    /// Advance a `for` loop's user-defined iterator through the generic
    /// `__next__` dispatch (a nested native call for a Python `__next__`).
    #[inline(always)]
    fn exec_for_iter_generic(
        &mut self,
        iterator: &Value,
        cached_next: &mut Option<Box<crate::interpreter::iteration::IterNextCacheEntry>>,
    ) -> Result<ForIterUserOutcome> {
        let saved = pyrust_core::take_captured_error_frames();
        match self.advance_loop_iterator(iterator, cached_next) {
            LoopIteratorAdvance::Item(value) => {
                if saved.is_some() {
                    pyrust_core::restore_captured_error_frames(saved);
                }
                Ok(ForIterUserOutcome::Item(value))
            }
            LoopIteratorAdvance::Error(error) if is_stop_iteration_error(&error) => {
                Ok(for_iter_exhausted(error, saved))
            }
            LoopIteratorAdvance::Error(error) => Err(error),
            LoopIteratorAdvance::NotIterator => {
                if saved.is_some() {
                    pyrust_core::restore_captured_error_frames(saved);
                }
                // `GetIter` already validated the iterator at loop entry; reaching
                // `NotIterator` during `ForIter` means `__next__` was deleted or
                // `__class__` was swapped mid-loop. CPython's `FOR_ITER` invokes
                // `_PyObject_NextNotImplemented`, which reports `not iterable`.
                Err(pyrust_core::type_err!(
                    "'{}' object is not iterable",
                    value_type_name_str(iterator),
                ))
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    #[inline(always)]
    fn exec_call_inline_binop(
        &self,
        regs: &mut RegSlice,
        code: &crate::bytecode::FnCode,
        callee: crate::bytecode::Reg,
        dst: crate::bytecode::Reg,
        a: crate::bytecode::Reg,
        op: crate::ast::BinaryOp,
        b: crate::bytecode::Reg,
        proto: u16,
        call_depth_cell: *const std::cell::Cell<usize>,
    ) -> bool {
        // SAFETY: `call_depth_cell` was obtained from `call_depth_cell()` on
        // the current OS thread at `run_bytecode_inner_impl` entry.
        if unsafe { &*call_depth_cell }.get() < max_call_depth(self)
            && let Some(result) = try_inline_leaf_binop(
                &regs[callee as usize],
                &regs[a as usize],
                &regs[b as usize],
                op,
                code,
                proto,
            )
        {
            regs[dst as usize] = result;
            return true;
        }
        false
    }

    /// Finish the `BinOp` just before `resume_pc` after its cached forward
    /// user-class dunder returned `NotImplemented` on the trampoline (#3572):
    /// the reflected dunder and the operator's fallback run exactly as the
    /// generic dispatch would have run them, without a second forward call.
    #[cold]
    #[inline(never)]
    fn exec_binop_resume_after_dunder(
        &mut self,
        regs: &mut RegSlice,
        code: &crate::bytecode::FnCode,
        resume_pc: usize,
        num_locals: crate::bytecode::Reg,
    ) -> Result<()> {
        let Some(crate::bytecode::Insn::BinOp(dst, lhs, op, rhs)) =
            resume_pc.checked_sub(1).and_then(|pc| code.insns.get(pc))
        else {
            return Err(PyError::runtime(
                "bytecode error: binary-dunder resume outside a BinOp".to_string(),
            ));
        };
        let l = vm_read(regs, *lhs, num_locals)?;
        let r = vm_read(regs, *rhs, num_locals)?;
        regs[*dst as usize] = self.eval_binary_after_forward_not_implemented(l, *op, r)?;
        Ok(())
    }

    /// Slow fallback for `CmpJumpIf*` / `CountCmpJump*` when fast integer or
    /// constant comparison declines.
    #[cold]
    #[inline(never)]
    fn exec_cmp_jump_slow(
        &mut self,
        regs: &RegSlice,
        lhs: crate::bytecode::Reg,
        op: crate::ast::BinaryOp,
        rhs: crate::bytecode::Reg,
        num_locals: crate::bytecode::Reg,
    ) -> Result<bool> {
        // `a is b` / `a is not b` (#3917): direct identity check without
        // `vm_read` clones, `eval_binary`, or `truthy_value`.  An unset
        // register falls through to `vm_read` for exact diagnostics.
        if let crate::ast::BinaryOp::Is | crate::ast::BinaryOp::IsNot = op
            && !regs[lhs as usize].is_unset()
            && !regs[rhs as usize].is_unset()
        {
            let identical = regs[lhs as usize].is_identical_to(&regs[rhs as usize]);
            return Ok(identical == matches!(op, crate::ast::BinaryOp::Is));
        }
        let l = vm_read(regs, lhs, num_locals)?;
        let r = vm_read(regs, rhs, num_locals)?;
        let result = self.eval_binary(l, op, r)?;
        self.truthy_value(&result)
    }

    /// Slow fallback for `CmpJumpIf*Const` when fast constant comparison declines.
    #[cold]
    #[inline(never)]
    fn exec_cmp_jump_const_slow(
        &mut self,
        regs: &RegSlice,
        lhs: crate::bytecode::Reg,
        op: crate::ast::BinaryOp,
        constant: &Value,
        num_locals: crate::bytecode::Reg,
    ) -> Result<bool> {
        if let crate::ast::BinaryOp::Is | crate::ast::BinaryOp::IsNot = op
            && !regs[lhs as usize].is_unset()
            && !constant.is_unset()
        {
            let identical = regs[lhs as usize].is_identical_to(constant);
            return Ok(identical == matches!(op, crate::ast::BinaryOp::Is));
        }
        let l = vm_read(regs, lhs, num_locals)?;
        let result = self.eval_binary(l, op, constant.clone())?;
        self.truthy_value(&result)
    }

    /// Dispatch exception-handling, awaitable, and `yield from` cold opcodes.
    /// Returns `Ok(None)` when `insn` belongs to another cold opcode group.
    #[allow(clippy::too_many_arguments)]
    #[inline(always)]
    fn exec_cold_control_insn(
        &mut self,
        insn: &crate::bytecode::Insn,
        code: &crate::bytecode::FnCode,
        regs: &mut RegSlice,
        pc: usize,
        num_locals: crate::bytecode::Reg,
        exc_handlers: &ExcHandlersBuf,
        exc_ctx_frame_base: usize,
        exc_saved_active_frame_base: usize,
    ) -> Result<Option<ColdInsnOutcome>> {
        use crate::bytecode::Insn;
        match insn {
            Insn::LoadExc(dst) => {
                if let Some(exc) = self.active_exception.as_ref() {
                    regs[*dst as usize] = exc.clone();
                    Ok(Some(ColdInsnOutcome::Continue))
                } else {
                    Err(Self::no_active_exception_err())
                }
            }
            Insn::LoadExcTraceback(dst, exc) => {
                regs[*dst as usize] = self.exec_load_exc_traceback(regs, *exc, num_locals)?;
                Ok(Some(ColdInsnOutcome::Continue))
            }
            Insn::MatchExcept(type_reg, offset) => {
                if self.exec_match_except(regs, *type_reg, num_locals)? {
                    Ok(Some(ColdInsnOutcome::Continue))
                } else {
                    Ok(Some(ColdInsnOutcome::Jump(*offset)))
                }
            }
            Insn::MatchExceptStar(desc_idx, offset) => {
                let desc = code.descs[*desc_idx as usize].as_match_except_star();
                if self.exec_match_except_star(
                    regs,
                    desc.type_reg,
                    desc.src_group,
                    desc.matched_dst,
                    num_locals,
                )? {
                    Ok(Some(ColdInsnOutcome::Continue))
                } else {
                    Ok(Some(ColdInsnOutcome::Jump(*offset)))
                }
            }
            Insn::EndExcept => {
                self.exec_end_except(exc_ctx_frame_base, exc_saved_active_frame_base);
                Ok(Some(ColdInsnOutcome::Continue))
            }
            Insn::PushExcContext(src) => {
                // `pc` already points past this instruction.
                let covering_handler = vm_covering_handler(code, exc_handlers, pc.wrapping_sub(1));
                self.exec_push_exc_context(regs, *src, num_locals, covering_handler)?;
                Ok(Some(ColdInsnOutcome::Continue))
            }
            Insn::PopExcContext => {
                self.exec_pop_exc_context(exc_ctx_frame_base, exc_saved_active_frame_base);
                Ok(Some(ColdInsnOutcome::Continue))
            }
            Insn::RaiseAssert(msg_reg) => {
                let msg = (*msg_reg != crate::bytecode::NO_ASSERT_MSG).then_some(*msg_reg);
                self.exec_raise_assert(regs, msg, num_locals)?;
                Ok(Some(ColdInsnOutcome::Continue))
            }
            Insn::RaiseValue(src) => {
                if let Some(outcome) = self.try_exec_raise_value_fast(
                    regs,
                    *src,
                    num_locals,
                    code,
                    pc,
                    exc_handlers,
                    exc_ctx_frame_base,
                    exc_saved_active_frame_base,
                )? {
                    return Ok(Some(outcome));
                }
                self.exec_raise_value(regs, *src, num_locals)?;
                Ok(Some(ColdInsnOutcome::Continue))
            }
            Insn::RaiseExceptStarResidual(src) => {
                self.exec_raise_except_star_residual(
                    regs,
                    *src,
                    num_locals,
                    exc_ctx_frame_base,
                    exc_saved_active_frame_base,
                )?;
                Ok(Some(ColdInsnOutcome::Continue))
            }
            Insn::RaiseFrom(src, cause_reg) => {
                self.exec_raise_from(regs, *src, *cause_reg, num_locals)?;
                Ok(Some(ColdInsnOutcome::Continue))
            }
            Insn::RaiseReRaise => {
                self.exec_raise_reraise(
                    code.has_exc_handlers,
                    exc_ctx_frame_base,
                    exc_saved_active_frame_base,
                )?;
                Ok(Some(ColdInsnOutcome::Continue))
            }
            Insn::GetAwaitable(dst, src) => {
                regs[*dst as usize] = self.exec_get_awaitable(regs, *src, num_locals)?;
                Ok(Some(ColdInsnOutcome::Continue))
            }
            Insn::YieldFrom {
                iter_reg,
                sent_reg,
                result_reg,
            } => match self.exec_yield_from_step(regs, *iter_reg, *sent_reg, num_locals)? {
                YieldFromStep::Yielded(yielded) => {
                    regs[*sent_reg as usize] = Value::none();
                    Ok(Some(ColdInsnOutcome::YieldFrom {
                        yielded,
                        sent_reg: *sent_reg,
                    }))
                }
                YieldFromStep::Completed(value) => {
                    regs[*result_reg as usize] = value;
                    Ok(Some(ColdInsnOutcome::Continue))
                }
            },
            _ => Ok(None),
        }
    }

    #[cold]
    #[inline(never)]
    fn no_active_exception_err() -> PyError {
        PyError::runtime("no active exception".to_string())
    }

    fn exec_load_exc_traceback(
        &mut self,
        regs: &RegSlice,
        exc: crate::bytecode::Reg,
        num_locals: crate::bytecode::Reg,
    ) -> Result<Value> {
        let exc_val = vm_read(regs, exc, num_locals)?;
        Ok(self.exception_traceback_value(&exc_val))
    }

    #[inline]
    fn exec_match_except(
        &mut self,
        regs: &RegSlice,
        type_reg: crate::bytecode::Reg,
        num_locals: crate::bytecode::Reg,
    ) -> Result<bool> {
        let exc = self.active_exception.as_ref().ok_or_else(|| {
            PyError::runtime("internal error: MatchExcept with no active exception".to_string())
        })?;
        // `except C:` naming the raised class or one of its single-base
        // ancestors matches without cloning `type_reg` or consulting the
        // generic check (#3827, #4150).  Check exact class pointer equality
        // first: an active exception instance's class always derives from
        // `BaseException` (never `object`), so exact hits skip both the base
        // walk and the TLS `object_class_singleton()` lookup.  Misses, unset
        // registers, tuples, and multiple inheritance keep the generic path.
        if let ValueKind::PyClass(expected) = regs[type_reg as usize].kind()
            && let ValueKind::PyInstance(instance) = exc.kind()
        {
            let exc_class = &instance.borrow().class;
            if Rc::ptr_eq(exc_class, expected) {
                return Ok(true);
            }
            if single_base_chain_contains(exc_class, expected)
                && !Rc::ptr_eq(expected, &crate::interpreter::object_class_singleton())
            {
                return Ok(true);
            }
        }
        let type_val = vm_read(regs, type_reg, num_locals)?;
        self.exception_matches(exc, &type_val)
    }

    /// PEP 654 `except*` filter: splits `regs[src_group]` against
    /// `regs[type_reg]`. Returns `Ok(true)` if any sub-exception matched
    /// (writing `matched_dst` and updating `src_group`), `Ok(false)` otherwise.
    fn exec_match_except_star(
        &mut self,
        regs: &mut RegSlice,
        type_reg: crate::bytecode::Reg,
        src_group: crate::bytecode::Reg,
        matched_dst: crate::bytecode::Reg,
        num_locals: crate::bytecode::Reg,
    ) -> Result<bool> {
        let type_val = vm_read(regs, type_reg, num_locals)?;
        let group_val = vm_read(regs, src_group, num_locals)?;
        match self.split_exception_group(&group_val, &type_val)? {
            None => Ok(false),
            Some((matched_group, remaining)) => {
                regs[matched_dst as usize] = matched_group;
                regs[src_group as usize] = remaining.unwrap_or_else(Value::none);
                Ok(true)
            }
        }
    }

    /// Normal exit from an `except` handler body: pops this handler's context
    /// entry, restores the prior `active_exception`, and clears the captured
    /// error-frame snapshot.
    #[inline(always)]
    fn exec_end_except(&mut self, exc_ctx_frame_base: usize, exc_saved_active_frame_base: usize) {
        if self.handled_exc_stack.len() > exc_ctx_frame_base {
            self.handled_exc_stack.pop();
        }
        if self.exc_saved_active.len() > exc_saved_active_frame_base
            && let Some(state) = self.exc_saved_active.pop()
        {
            self.active_exception = state.prev_active;
            if state.parked_catch_frames {
                // The handler is done with its exception: release any unwound
                // frames parked in this frame's reusable placeholder (#3828).
                self.release_parked_catch_frames();
            }
        } else {
            self.active_exception = None;
        }
        pyrust_core::reset_captured_error_frames();
    }

    /// Pop the current frame's innermost handled-exception state, restoring
    /// the `active_exception` it saved.  Returns `false` (changing nothing but
    /// a stray `handled_exc_stack` entry) when the frame holds no state.
    fn vm_pop_exc_state(
        &mut self,
        exc_ctx_frame_base: usize,
        exc_saved_active_frame_base: usize,
    ) -> bool {
        if self.handled_exc_stack.len() > exc_ctx_frame_base {
            self.handled_exc_stack.pop();
        }
        if self.exc_saved_active.len() > exc_saved_active_frame_base
            && let Some(state) = self.exc_saved_active.pop()
        {
            self.active_exception = state.prev_active;
            if state.parked_catch_frames {
                // The handler is done with its exception: release any unwound
                // frames parked in this frame's reusable placeholder (#3828).
                self.release_parked_catch_frames();
            }
            true
        } else {
            false
        }
    }

    /// Temporarily install `regs[src]` as the active exception context for a
    /// PEP 654 `except*` handler scope.  `covering_handler` is the scope's
    /// handler-local catch, which pops this state if the handler body raises.
    fn exec_push_exc_context(
        &mut self,
        regs: &RegSlice,
        src: crate::bytecode::Reg,
        num_locals: crate::bytecode::Reg,
        covering_handler: u32,
    ) -> Result<()> {
        let val = vm_read(regs, src, num_locals)?;
        self.cold
            .push_exc_ctx_marks
            .push((self.handled_exc_stack.len(), self.exc_saved_active.len()));
        self.exc_saved_active.push(ExcSavedState {
            prev_active: self.active_exception.clone(),
            covering_handler,
            parked_catch_frames: false,
        });
        self.handled_exc_stack.push(val.clone());
        self.active_exception = Some(val);
        Ok(())
    }

    /// Undo a `PushExcContext` after the bracketed block finishes.
    fn exec_pop_exc_context(
        &mut self,
        exc_ctx_frame_base: usize,
        exc_saved_active_frame_base: usize,
    ) {
        if let Some((saved_handled_len, saved_active_len)) = self.cold.push_exc_ctx_marks.pop() {
            let target_handled = saved_handled_len.max(exc_ctx_frame_base);
            self.handled_exc_stack.truncate(target_handled);
            let target_active = saved_active_len.max(exc_saved_active_frame_base);
            if self.exc_saved_active.len() > target_active {
                self.active_exception = self.exc_saved_active[target_active].prev_active.clone();
                self.exc_saved_active.truncate(target_active);
            } else {
                self.active_exception = self.handled_exc_stack.last().cloned();
            }
        }
    }

    fn exec_raise_assert(
        &mut self,
        regs: &RegSlice,
        msg_reg: Option<crate::bytecode::Reg>,
        num_locals: crate::bytecode::Reg,
    ) -> Result<()> {
        let msg = match msg_reg {
            Some(r) => Some(vm_read(regs, r, num_locals)?),
            None => None,
        };
        let exc = self.prepare_assertion_error(msg)?;
        Err(PyError::raised(exc))
    }

    /// Fast paths for `Insn::RaiseValue` when neither trace nor monitoring
    /// hooks are active (#4150):
    /// 1. **Direct in-frame catch**: when `code.exc_table[raise_pc]` names a
    ///    local handler (and no PEP 695 type-param env or escaped inlined
    ///    comprehension span needs restoration), prepare the exception, record
    ///    its lazy-PC deferred traceback, install handler state, and jump
    ///    straight to `handler_pc` without `PyError` boxing/unboxing or
    ///    `vm_handle_or_unwind_error`.
    /// 2. **Zero-alloc `ForIter` `StopIteration` fast exit**: when there is no
    ///    local handler, the top trampolined frame is a `ForIter` `__next__`
    ///    call (`TRAMP_DST_FOR_ITER_NEXT`), and `regs[src]` is the unmodified
    ///    canonical `StopIteration` class, signal exhaustion via a lightweight
    ///    `PyErrorKind::Named("StopIteration", "")` without allocating a
    ///    throwaway `StopIteration` `PyInstance`.
    #[allow(clippy::too_many_arguments)]
    fn try_exec_raise_value_fast(
        &mut self,
        regs: &RegSlice,
        src: crate::bytecode::Reg,
        num_locals: crate::bytecode::Reg,
        code: &crate::bytecode::FnCode,
        pc: usize,
        exc_handlers: &ExcHandlersBuf,
        exc_ctx_frame_base: usize,
        exc_saved_active_frame_base: usize,
    ) -> Result<Option<ColdInsnOutcome>> {
        if self.vm_hooks_flags & (VM_HOOK_TRACE | VM_HOOK_MONITOR) != 0 {
            return Ok(None);
        }
        let raise_pc = pc.wrapping_sub(1);
        let local_handler = if code.exc_table.is_empty() {
            if exc_handlers.is_empty() {
                None
            } else {
                // Dynamic handler stack requires `&mut exc_handlers`: keep
                // the standard `vm_handle_or_unwind_error` path.
                return Ok(None);
            }
        } else {
            code.exc_table
                .get(raise_pc)
                .copied()
                .filter(|&h| h != crate::bytecode::EXC_NO_HANDLER)
                .map(|h| h as usize)
        };
        if let Some(h) = local_handler {
            if self.cold.inlined_comp_escaped_span.is_some() || self.env.borrow().parent.is_some() {
                return Ok(None);
            }
            let Ok(offset) = i32::try_from(h as isize - pc as isize) else {
                return Ok(None);
            };
            let catch_loc = crate::interpreter::introspection::CatchLocation::LazyPc {
                code,
                pc: raise_pc as u32,
            };
            if let ValueKind::PyClass(class) = regs[src as usize].kind()
                && let Some(exc) = self.try_construct_fast_builtin_base_exception(class)
            {
                self.record_inframe_raised_exception(&exc, catch_loc);
                self.handle_vm_raised_inframe(
                    exc,
                    h,
                    &code.exc_table,
                    exc_ctx_frame_base,
                    exc_saved_active_frame_base,
                );
                return Ok(Some(ColdInsnOutcome::Jump(offset)));
            }
            let val = vm_read(regs, src, num_locals)?;
            match self.prepare_and_record_inframe_raise(val, catch_loc)? {
                crate::interpreter::exceptions::InframeRaiseOutcome::Caught(exc) => {
                    self.handle_vm_raised_inframe(
                        exc,
                        h,
                        &code.exc_table,
                        exc_ctx_frame_base,
                        exc_saved_active_frame_base,
                    );
                    return Ok(Some(ColdInsnOutcome::Jump(offset)));
                }
                crate::interpreter::exceptions::InframeRaiseOutcome::Fallback(err) => {
                    return Err(err);
                }
            }
        }
        // No local handler: if unwinding directly out of a trampolined
        // `ForIter` `__next__` frame on bare `raise StopIteration`, return a
        // zero-alloc `ColdInsnOutcome::ForIterStopIter` signal instead of
        // allocating a heap `PyError` only to immediately drop it (#4221).
        if self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS == 0
            && self
                .tramp_stack
                .last()
                .is_some_and(|top| top.dst & TRAMP_DST_FOR_ITER_NEXT != 0)
            && Self::is_unmodified_canonical_stop_iteration(&regs[src as usize])
        {
            return Ok(Some(ColdInsnOutcome::ForIterStopIter));
        }
        Ok(None)
    }

    /// Zero-alloc exit from a trampolined `ForIter` `__next__` frame on bare
    /// `raise StopIteration` with no local handler and no active frame hooks
    /// (#4221).
    ///
    /// Verifies `self.tramp_stack.len() > floor` (never popping across a
    /// nested `run_bytecode_inner_impl` or generator-drive boundary); when
    /// popping across a boundary is disallowed, falls back to raising a
    /// canonical `StopIteration` `PyError`.
    #[inline(never)]
    fn vm_for_iter_stop_iter_fast(&mut self, st: &mut UnwindState) -> Result<usize> {
        let floor = if self.gen_drive_stack.len() > st.gen_base {
            self.gen_drive_stack.last().unwrap().tramp_floor as usize
        } else {
            st.tramp_base
        };
        let tramp_len = self.tramp_stack.len();
        if tramp_len <= floor
            || !self
                .tramp_stack
                .last()
                .is_some_and(|top| top.dst & TRAMP_DST_FOR_ITER_NEXT != 0)
        {
            self.reraise_is_bare = false;
            self.cold.reraised_with_traceback = None;
            return Err(PyError::named("StopIteration", String::new()));
        }
        self.reraise_is_bare = false;
        self.cold.reraised_with_traceback = None;
        self.cold.inlined_comp_escaped_span = None;
        self.cold.raise_context_attached = None;
        pyrust_core::reset_captured_error_frames();

        // Fast scalar pop matching `vm_tramp_return` when the `__next__` frame
        // is loop-free, intra-module, and has no escaped frame caches.
        let top = unsafe { &*self.tramp_stack.as_ptr().add(tramp_len - 1) };
        if top.parked_iter_slots == NO_PARKED_ITER_SLOTS
            && top.saved_env.is_none()
            && top.memo_key.is_none()
            && self.vm_frame_caches.is_none()
        {
            let (
                depth_guard,
                saved_regs,
                saved_cells,
                saved_pc,
                saved_base,
                saved_code_ptr,
                saved_num_locals,
            ) = unsafe {
                let frame = self.tramp_stack.as_ptr().add(tramp_len - 1);
                self.tramp_stack.set_len(tramp_len - 1);
                (
                    std::ptr::read(std::ptr::addr_of!((*frame)._depth_guard)),
                    std::ptr::read(std::ptr::addr_of!((*frame).saved_regs)),
                    std::ptr::read(std::ptr::addr_of!((*frame).saved_cells)),
                    std::ptr::read(std::ptr::addr_of!((*frame).saved_pc)),
                    std::ptr::read(std::ptr::addr_of!((*frame).saved_base)),
                    std::ptr::read(std::ptr::addr_of!((*frame).saved_code_ptr)),
                    std::ptr::read(std::ptr::addr_of!((*frame).saved_num_locals)),
                )
            };
            Value::truncate_values(&mut self.tramp_arena, *st.tramp_active_base);
            *st.tramp_active_base = saved_base;
            *st.regs = saved_regs;
            *st.cells = saved_cells;
            *st.pc = saved_pc;
            *st.code_ptr = saved_code_ptr;
            *st.num_locals = saved_num_locals;
            // SAFETY: `st.call_depth_cell` was obtained from `call_depth_cell()`
            // on the current OS thread at `run_bytecode_inner_impl` entry.
            unsafe { depth_guard.leave_with(st.call_depth_cell) };
            let vlen = self.vm_frame_views.len();
            if vlen != 0 {
                // SAFETY: `vlen > 0` and `vm_frame_caches` is `None`.
                unsafe {
                    let view_ptr = self.vm_frame_views.as_mut_ptr().add(vlen - 1);
                    self.vm_frame_views.set_len(vlen - 1);
                    std::ptr::drop_in_place(view_ptr);
                }
            }
        } else {
            self.vm_tramp_pop_special_frame(st);
        }

        // SAFETY: `code_ptr` was just restored to the caller's live `FnCode`.
        let code: &crate::bytecode::FnCode = unsafe { &**st.code_ptr };
        let exit = match code.insns.get((*st.pc).wrapping_sub(1)) {
            Some(crate::bytecode::Insn::ForIter(_, _, offset)) => vm_jump_pc(*st.pc, *offset, code),
            _ => Err(PyError::runtime(
                "ForIter __next__ frame returned to a non-ForIter instruction".to_string(),
            )),
        };
        match exit {
            Ok(exit_pc) => Ok(exit_pc),
            Err(error) => {
                debug_assert!(self.cold.pending_caller_raise.is_none());
                self.cold.pending_caller_raise = Some((error, *st.pc));
                Ok(VM_PC_PENDING_RAISE)
            }
        }
    }

    fn exec_raise_value(
        &mut self,
        regs: &RegSlice,
        src: crate::bytecode::Reg,
        num_locals: crate::bytecode::Reg,
    ) -> Result<()> {
        let val = vm_read(regs, src, num_locals)?;
        let exc = self.prepare_explicit_raise(val)?;
        Err(PyError::raised(exc))
    }

    fn exec_raise_except_star_residual(
        &mut self,
        regs: &RegSlice,
        src: crate::bytecode::Reg,
        num_locals: crate::bytecode::Reg,
        exc_ctx_frame_base: usize,
        exc_saved_active_frame_base: usize,
    ) -> Result<()> {
        let packed = vm_read(regs, src, num_locals)?;
        let exc = self.prepare_except_star_reraise(&packed)?;
        // Pop the try-except* handler's own exception context before
        // propagating the final residual / combined group so outer handlers
        // see the pre-try active exception.
        self.vm_pop_exc_state(exc_ctx_frame_base, exc_saved_active_frame_base);
        Err(PyError::raised(exc))
    }

    fn exec_raise_from(
        &mut self,
        regs: &RegSlice,
        src: crate::bytecode::Reg,
        cause_reg: crate::bytecode::Reg,
        num_locals: crate::bytecode::Reg,
    ) -> Result<()> {
        let val = vm_read(regs, src, num_locals)?;
        let cause_raw = vm_read(regs, cause_reg, num_locals)?;
        let exc = self.prepare_explicit_raise_from(val, cause_raw)?;
        Err(PyError::raised(exc))
    }

    /// Bare `raise`, unmatched-except fall-through, and implicit `finally`
    /// re-raise (#2405).
    ///
    /// A handler-free frame (`frame_has_handlers == false`) owns no entry of
    /// the handled-exception stacks: a bare `raise` there re-raises the
    /// exception its caller is handling and leaves that state untouched, as a
    /// native frame's exit would restore it. A trampolined callee shares its VM
    /// entry's stack bases with its caller, whose handler may catch the error
    /// and still owns those entries (#3571).
    fn exec_raise_reraise(
        &mut self,
        frame_has_handlers: bool,
        exc_ctx_frame_base: usize,
        exc_saved_active_frame_base: usize,
    ) -> Result<()> {
        let exc = self
            .active_exception
            .clone()
            .ok_or_else(|| PyError::runtime("No active exception to reraise".to_string()))?;
        // A frame with handlers but no state of its own (a bare `raise` of the
        // caller's exception outside any `except` body) keeps that exception
        // active, as CPython does.
        if frame_has_handlers {
            self.vm_pop_exc_state(exc_ctx_frame_base, exc_saved_active_frame_base);
        }
        self.reraise_is_bare = true;
        self.reset_captured_frames_if_reraise(&exc);
        Err(PyError::raised(exc))
    }

    fn exec_get_awaitable(
        &mut self,
        regs: &RegSlice,
        src: crate::bytecode::Reg,
        num_locals: crate::bytecode::Reg,
    ) -> Result<Value> {
        let awaited = vm_read(regs, src, num_locals)?;
        self.get_awaitable(&awaited)
    }

    /// Cold error-dispatch body invoked by `vm_try!`: publishes PEP 657 caret
    /// anchor, tries in-frame exception handling (restoring PEP 695 type-param
    /// env if caught), and falls through to `vm_unwind_error` on escape.
    #[cold]
    #[inline(never)]
    fn vm_handle_or_unwind_error(
        &mut self,
        err: PyError,
        code: &crate::bytecode::FnCode,
        frame_base_env: &EnvRef,
        st: &mut UnwindState,
    ) -> UnwindOutcome {
        let raise_pc = (*st.pc).wrapping_sub(1);
        if self.vm_hooks_flags & (VM_HOOK_TRACE | VM_HOOK_MONITOR) == 0 {
            let table_handler = if code.exc_table.is_empty() {
                None
            } else {
                code.exc_table
                    .get(raise_pc)
                    .copied()
                    .filter(|&t| t != crate::bytecode::EXC_NO_HANDLER)
                    .map(|t| t as usize)
            };
            let has_local_handler = table_handler.is_some()
                || (code.exc_table.is_empty() && !st.exc_handlers.is_empty());
            if !has_local_handler {
                // A `for` loop's trampolined `__next__` raised `StopIteration`
                // (#3682, #3828): the error is immediately discarded, so skip
                // line/caret lookups and implicit-context checks.
                let floor = if self.gen_drive_stack.len() > st.gen_base {
                    self.gen_drive_stack.last().unwrap().tramp_floor as usize
                } else {
                    st.tramp_base
                };
                if self.vm_hooks_flags & VM_HOOK_PROFILE == 0
                    && self.tramp_stack.len() > floor
                    && self
                        .tramp_stack
                        .last()
                        .is_some_and(|top| top.dst & TRAMP_DST_FOR_ITER_NEXT != 0)
                    && is_stop_iteration_error(&err)
                {
                    self.cold.inlined_comp_escaped_span = None;
                    self.cold.raise_context_attached = None;
                    return UnwindOutcome::Continue(self.vm_for_iter_next_exhausted(err, st));
                }
                let insn_col_span = code.col_at(raise_pc);
                let col_span = match self.cold.inlined_comp_escaped_span.take() {
                    Some(comp_span) => comp_span.or(insn_col_span),
                    None => insn_col_span,
                };
                let raise_line = code.line_at(raise_pc);
                self.cold.raise_context_attached = None;
                let escaped = if self.handled_exc_stack.is_empty() {
                    err
                } else {
                    self.escape_with_implicit_context(err)
                };
                return match self.vm_unwind_error_at(escaped, st, raise_line, col_span) {
                    UnwindOutcome::Resume(h) => {
                        self.vm_resume_frame_base_env(frame_base_env);
                        UnwindOutcome::Resume(h)
                    }
                    escape => escape,
                };
            }
            if self.cold.inlined_comp_escaped_span.is_none() {
                // Hook-free local catch: defer `line_at`, `col_at`, and TLS
                // `CURRENT_VM_COL_SPAN` into the parked placeholder until
                // `e.__traceback__` is actually materialized (#4150).
                let catch_loc = crate::interpreter::introspection::CatchLocation::LazyPc {
                    code,
                    pc: raise_pc as u32,
                };
                if let Some(h) = table_handler {
                    if matches!(err.kind(), pyrust_core::PyErrorKind::KeyError(_)) {
                        let pyrust_core::PyErrorKind::KeyError(key) = err.into_kind() else {
                            unreachable!()
                        };
                        let h = self.handle_vm_key_error_inframe(
                            key,
                            h,
                            &code.exc_table,
                            st.exc_ctx_frame_base,
                            st.exc_saved_active_frame_base,
                            catch_loc,
                        );
                        self.vm_resume_frame_base_env(frame_base_env);
                        return UnwindOutcome::Resume(h);
                    }
                    return match self.handle_vm_error_known_table_handler(
                        err,
                        h,
                        st.exc_ctx_frame_base,
                        st.exc_saved_active_frame_base,
                        &code.exc_table,
                        catch_loc,
                        false,
                    ) {
                        Ok(h) => {
                            self.vm_resume_frame_base_env(frame_base_env);
                            UnwindOutcome::Resume(h)
                        }
                        Err(escaped) => {
                            let col_span = code.col_at(raise_pc);
                            let raise_line = code.line_at(raise_pc);
                            match self.vm_unwind_error_at(escaped, st, raise_line, col_span) {
                                UnwindOutcome::Resume(h) => {
                                    self.vm_resume_frame_base_env(frame_base_env);
                                    UnwindOutcome::Resume(h)
                                }
                                escape => escape,
                            }
                        }
                    };
                }
                return match self.handle_vm_error(
                    err,
                    st.exc_handlers,
                    st.exc_ctx_frame_base,
                    st.exc_saved_active_frame_base,
                    &code.exc_table,
                    raise_pc,
                    catch_loc,
                ) {
                    Ok(h) => {
                        self.vm_resume_frame_base_env(frame_base_env);
                        UnwindOutcome::Resume(h)
                    }
                    Err(escaped) => {
                        let col_span = code.col_at(raise_pc);
                        let raise_line = code.line_at(raise_pc);
                        match self.vm_unwind_error_at(escaped, st, raise_line, col_span) {
                            UnwindOutcome::Resume(h) => {
                                self.vm_resume_frame_base_env(frame_base_env);
                                UnwindOutcome::Resume(h)
                            }
                            escape => escape,
                        }
                    }
                };
            }
        }
        let insn_col_span = code.col_at(raise_pc);
        let col_span = match self.cold.inlined_comp_escaped_span.take() {
            Some(comp_span) => comp_span.or(insn_col_span),
            None => insn_col_span,
        };
        pyrust_core::set_current_vm_col_span(col_span);
        let raise_line = code.line_at(raise_pc);
        let trace_active = self.vm_hooks_flags & VM_HOOK_TRACE != 0;
        let err = if trace_active {
            // The trace function runs Python code between the raise and the
            // catch, so the raise site's context note no longer proves the
            // catch-site attach redundant (#3827).
            self.cold.raise_context_attached = None;
            match self.vm_hook_exception(&err, raise_line) {
                Ok(()) => err,
                Err(trace_err) => trace_err,
            }
        } else {
            err
        };
        let err = if self.vm_hooks_flags & VM_HOOK_MONITOR != 0 {
            let handler = Self::vm_local_handler(code, st.exc_handlers, raise_pc);
            self.vm_monitor_raise(code, raise_pc, err, handler)
        } else {
            err
        };
        match self.handle_vm_error(
            err,
            st.exc_handlers,
            st.exc_ctx_frame_base,
            st.exc_saved_active_frame_base,
            &code.exc_table,
            raise_pc,
            crate::interpreter::introspection::CatchLocation::Resolved { lineno: raise_line },
        ) {
            Ok(h) => {
                self.vm_resume_frame_base_env(frame_base_env);
                UnwindOutcome::Resume(h)
            }
            Err(escaped) => {
                let unwind_col = if trace_active {
                    pyrust_core::get_current_vm_col_span()
                } else {
                    col_span
                };
                match self.vm_unwind_error_at(escaped, st, raise_line, unwind_col) {
                    UnwindOutcome::Resume(h) => {
                        self.vm_resume_frame_base_env(frame_base_env);
                        UnwindOutcome::Resume(h)
                    }
                    escape => escape,
                }
            }
        }
    }

    /// The handler of this frame an exception raised at `raise_pc` lands on,
    /// if any (the same choice `handle_vm_error` makes).
    #[cold]
    fn vm_local_handler(
        code: &crate::bytecode::FnCode,
        exc_handlers: &ExcHandlersBuf,
        raise_pc: usize,
    ) -> Option<usize> {
        if code.exc_table.is_empty() {
            exc_handlers.last().copied()
        } else {
            code.exc_table
                .get(raise_pc)
                .copied()
                .filter(|&handler| handler != crate::bytecode::EXC_NO_HANDLER)
                .map(|handler| handler as usize)
        }
    }

    /// Re-install the VM entry's base env before a handler runs, as an in-frame
    /// catch always has: a PEP 695 type-param scope does not outlive the
    /// statement it was raised in.
    ///
    /// Also applied when [`Self::vm_unwind_error`] resumes at a handler after
    /// unwinding trampolined frames (#3571). Only this entry's natively-entered
    /// bottom frame can hold a handler (trampolined callees and driven
    /// generators are handler-free), so the base env is always the catching
    /// frame's.
    #[inline]
    fn vm_resume_frame_base_env(&mut self, frame_base_env: &EnvRef) {
        if !Rc::ptr_eq(&self.env, frame_base_env) {
            self.env = Rc::clone(frame_base_env);
            bump_global_struct_version(self);
        }
    }

    /// Dispatch a pending injected exception (`generator.throw()` / `close()`)
    /// before fetching the next instruction.
    #[cold]
    #[inline(never)]
    fn vm_handle_pending_inject(
        &mut self,
        err: PyError,
        code: &crate::bytecode::FnCode,
        pc: usize,
        exc_handlers: &mut ExcHandlersBuf,
        exc_ctx_frame_base: usize,
        exc_saved_active_frame_base: usize,
    ) -> UnwindOutcome {
        let inject_pc = pc.wrapping_sub(1);
        let inject_col = code.col_at(inject_pc);
        let inject_line = match code.line_at(inject_pc) {
            0 => pyrust_core::get_current_vm_line(),
            ln => ln,
        };
        pyrust_core::set_current_vm_col_span(inject_col);
        // `sys.monitoring`: the thrown exception is raised at the yield.
        let err = if self.vm_hooks_flags & VM_HOOK_MONITOR != 0 {
            let handler = Self::vm_local_handler(code, exc_handlers, inject_pc);
            self.vm_monitor_raise(code, inject_pc, err, handler)
        } else {
            err
        };
        match self.handle_vm_error(
            err,
            exc_handlers,
            exc_ctx_frame_base,
            exc_saved_active_frame_base,
            &code.exc_table,
            inject_pc,
            crate::interpreter::introspection::CatchLocation::Resolved {
                lineno: inject_line,
            },
        ) {
            Ok(h) => UnwindOutcome::Resume(h),
            Err(escaped) => {
                pyrust_core::set_current_vm_line(inject_line);
                pyrust_core::set_current_vm_col_span(inject_col);
                UnwindOutcome::Escape(escaped)
            }
        }
    }

    /// Evaluate loop-entry guard opcodes (`JumpIfNotInt`, `JumpIfNotSeq`,
    /// `JumpIfIterNot*`, `JumpIfNotBuiltinLen`), returning `Some(offset)` when
    /// the guard fails.
    ///
    /// While `sys.settrace` / `sys.setprofile` is active (`bypass_for_hooks`),
    /// always divert to the original in-place loop so per-statement line
    /// events, `f_globals` syncs, and builtin `len()` profile hooks remain
    /// exact — matching `CallInlineBinOp`'s hook guard.
    #[inline(always)]
    fn eval_entry_guard_jump(
        insn: &crate::bytecode::Insn,
        code: &crate::bytecode::FnCode,
        regs: &RegSlice,
        iters: &ItersBuf,
        bypass_for_hooks: bool,
    ) -> Option<i32> {
        use crate::bytecode::Insn;
        if bypass_for_hooks {
            return match insn {
                Insn::JumpIfNotInt(_, offset)
                | Insn::JumpIfNotSeq(_, offset)
                | Insn::JumpIfIterNotIntRange(_, offset)
                | Insn::JumpIfIterNotIntRangeExact(_, offset)
                | Insn::JumpIfIterNotIndexedSeq(_, offset)
                | Insn::JumpIfIterNotPairCursor(_, offset)
                | Insn::JumpIfIterNotEnumerate(_, offset)
                | Insn::JumpIfNotBuiltinLen(_, offset) => Some(*offset),
                _ => None,
            };
        }
        match insn {
            Insn::JumpIfNotInt(reg, offset) => {
                (!value_passes_int_guard(&regs[*reg as usize])).then_some(*offset)
            }
            Insn::JumpIfNotSeq(reg, offset) => {
                (!value_is_exact_seq(&regs[*reg as usize])).then_some(*offset)
            }
            Insn::JumpIfIterNotIntRange(slot, offset) => {
                (!iter_slot_is_int_range(iters[*slot as usize].as_ref())).then_some(*offset)
            }
            Insn::JumpIfIterNotIntRangeExact(desc_idx, offset) => {
                let guard = code.descs[*desc_idx as usize].as_int_range_exact_guard();
                (!iter_slot_is_int_range_exact(iters[guard.slot as usize].as_ref(), guard))
                    .then_some(*offset)
            }
            Insn::JumpIfIterNotIndexedSeq(slot, offset) => {
                (!iter_slot_is_indexed_sequence(iters[*slot as usize].as_ref())).then_some(*offset)
            }
            Insn::JumpIfIterNotPairCursor(slot, offset) => {
                (!iter_slot_is_pair_cursor(iters[*slot as usize].as_ref())).then_some(*offset)
            }
            Insn::JumpIfIterNotEnumerate(slot, offset) => {
                (!iter_slot_is_enumerate(iters[*slot as usize].as_ref())).then_some(*offset)
            }
            Insn::JumpIfNotBuiltinLen(reg, offset) => {
                (!value_is_builtin_len(&regs[*reg as usize])).then_some(*offset)
            }
            _ => None,
        }
    }

    /// Advance a PEP 380 `YieldFrom` sub-iterator one step.
    fn exec_yield_from_step(
        &mut self,
        regs: &RegSlice,
        iter_reg: crate::bytecode::Reg,
        sent_reg: crate::bytecode::Reg,
        num_locals: crate::bytecode::Reg,
    ) -> Result<YieldFromStep> {
        let iter_val = vm_read(regs, iter_reg, num_locals)?;
        let sent_val = vm_read(regs, sent_reg, num_locals)?;
        let saved = pyrust_core::take_captured_error_frames();
        match self.yield_from_advance(&iter_val, sent_val) {
            Ok(yielded) => {
                if saved.is_some() {
                    pyrust_core::restore_captured_error_frames(saved);
                }
                Ok(YieldFromStep::Yielded(yielded))
            }
            Err(ref e) if is_stop_iteration_error(e) => {
                let stop_val = extract_stop_iteration_value(e);
                pyrust_core::restore_captured_error_frames(saved);
                Ok(YieldFromStep::Completed(
                    stop_val.unwrap_or_else(Value::none),
                ))
            }
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod identity_cmp_jump_fast_tests {
    use super::{Interpreter, RegSlice, Value};
    use crate::ast::BinaryOp;

    fn run_cmp_jump(
        interp: &mut Interpreter,
        lhs: Value,
        op: BinaryOp,
        rhs: Value,
        num_locals: crate::bytecode::Reg,
    ) -> crate::interpreter::Result<bool> {
        let mut slots = vec![lhs, rhs];
        // SAFETY: `slots` outlives `regs` and is not otherwise accessed.
        let regs = unsafe { RegSlice::from_raw(slots.as_mut_ptr(), slots.len()) };
        interp.exec_cmp_jump_slow(&regs, 0, op, 1, num_locals)
    }

    fn run_cmp_jump_const(
        interp: &mut Interpreter,
        lhs: Value,
        op: BinaryOp,
        constant: &Value,
        num_locals: crate::bytecode::Reg,
    ) -> crate::interpreter::Result<bool> {
        let mut slots = vec![lhs];
        // SAFETY: `slots` outlives `regs` and is not otherwise accessed.
        let regs = unsafe { RegSlice::from_raw(slots.as_mut_ptr(), slots.len()) };
        interp.exec_cmp_jump_const_slow(&regs, 0, op, constant, num_locals)
    }

    #[test]
    fn cmp_jump_slow_identity_fast_arm_handles_values_and_unset_errors() {
        let mut interp = Interpreter::default();
        let list_a = Value::list(vec![Value::int(1)]);
        let list_b = Value::list(vec![Value::int(1)]);
        let nan_a = Value::float(f64::NAN);
        let nan_b = Value::float(f64::NAN);
        let ve_rc = crate::interpreter::lookup_exc_class("ValueError").unwrap();
        let te_rc = crate::interpreter::lookup_exc_class("TypeError").unwrap();
        let ve_cls_a = Value::py_class(std::rc::Rc::clone(&ve_rc));
        let ve_cls_b = Value::py_class(ve_rc);
        let te_cls = Value::py_class(te_rc);

        let cases = [
            (Value::none(), Value::none(), true),
            (Value::bool_(true), Value::int(1), false),
            (Value::int(42), Value::int(42), true),
            (Value::float(0.0), Value::float(-0.0), false),
            (nan_a.clone(), nan_a.clone(), true),
            (nan_a, nan_b, false),
            (list_a.clone(), list_a.clone(), true),
            (list_a.clone(), list_b.clone(), false),
            (ve_cls_a.clone(), ve_cls_b, true),
            (ve_cls_a, te_cls, false),
            (Value::ellipsis(), Value::ellipsis(), true),
        ];

        for (lhs, rhs, expected) in cases {
            assert_eq!(
                run_cmp_jump(&mut interp, lhs.clone(), BinaryOp::Is, rhs.clone(), 2).unwrap(),
                expected
            );
            assert_eq!(
                run_cmp_jump(&mut interp, lhs.clone(), BinaryOp::IsNot, rhs.clone(), 2).unwrap(),
                !expected
            );
            assert_eq!(
                run_cmp_jump_const(&mut interp, lhs.clone(), BinaryOp::Is, &rhs, 1).unwrap(),
                expected
            );
            assert_eq!(
                run_cmp_jump_const(&mut interp, lhs, BinaryOp::IsNot, &rhs, 1).unwrap(),
                !expected
            );
        }

        // Unset local operands must still raise NameError via `vm_read`.
        let err_lhs =
            run_cmp_jump(&mut interp, Value::unset(), BinaryOp::Is, Value::none(), 2).unwrap_err();
        assert!(
            err_lhs
                .to_string()
                .contains("local variable referenced before assignment"),
            "unexpected lhs error: {err_lhs}"
        );
        let err_rhs = run_cmp_jump(
            &mut interp,
            Value::none(),
            BinaryOp::IsNot,
            Value::unset(),
            2,
        )
        .unwrap_err();
        assert!(
            err_rhs
                .to_string()
                .contains("local variable referenced before assignment"),
            "unexpected rhs error: {err_rhs}"
        );
        let err_const =
            run_cmp_jump_const(&mut interp, Value::unset(), BinaryOp::Is, &list_a, 1).unwrap_err();
        assert!(
            err_const
                .to_string()
                .contains("local variable referenced before assignment"),
            "unexpected const lhs error: {err_const}"
        );
        // Unset temp register (>= num_locals) must keep internal temp diagnostic.
        let err_temp =
            run_cmp_jump(&mut interp, Value::unset(), BinaryOp::Is, Value::none(), 0).unwrap_err();
        assert!(
            err_temp
                .to_string()
                .contains("internal: temp register read before write"),
            "unexpected temp error: {err_temp}"
        );
    }
}
