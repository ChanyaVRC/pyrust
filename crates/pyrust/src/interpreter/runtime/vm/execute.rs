include!("trampoline.rs");
include!("control_ops.rs");
include!("match_ops.rs");
include!("cold_ops.rs");
include!("hooks.rs");

impl Interpreter {
    #[allow(clippy::too_many_arguments)]
    #[cfg_attr(
        all(target_os = "windows", target_env = "msvc"),
        unsafe(link_section = ".vmtext")
    )]
    fn run_bytecode_inner_impl(
        &mut self,
        code: &crate::bytecode::FnCode,
        mut regs: RegSlice,
        mut cells: CellSlice,
        iters_init: ItersBuf,
        exc_handlers_init: ExcHandlersBuf,
        start_pc: usize,
        inject_exc: Option<PyError>,
        gen_handled_slice: HandledExcBuf,
        gen_active_exception: Option<Value>,
        gen_exc_saved_active: Vec<ExcSavedState>,
    ) -> Result<FrameOutcome> {
        use crate::bytecode::Insn;

        let mut code_ptr: *const crate::bytecode::FnCode = code;
        let mut num_locals = code.num_locals;
        let mut iters: ItersBuf = iters_init;
        let mut iter_next_cache: IterCacheBuf = IterCacheBuf::new();
        let mut exc_handlers: ExcHandlersBuf = exc_handlers_init;
        let mut pc: usize = start_pc;
        // Safepoint epoch this activation last released its dead temporaries at;
        // a resumed generator frame (`start_pc != 0`) starts out stale.
        let mut safepoint_epoch: usize = self
            .cold
            .safepoint_epoch
            .wrapping_sub(usize::from(start_pc != 0));
        let mut pending_inject: Option<PyError> = inject_exc;

        let exc_ctx_frame_base: usize = self.handled_exc_stack.len();
        let exc_saved_active_frame_base: usize = self.exc_saved_active.len();
        let frame_base_env: EnvRef = Rc::clone(&self.env);

        if !gen_handled_slice.is_empty() {
            self.handled_exc_stack.extend(gen_handled_slice);
        }
        if !gen_exc_saved_active.is_empty() {
            self.exc_saved_active.extend(gen_exc_saved_active);
        }
        if gen_active_exception.is_some() {
            self.active_exception = gen_active_exception;
        }

        let tramp_base: usize = self.tramp_stack.len();
        let gen_base: usize = self.gen_drive_stack.len();
        let mut tramp_active_base: usize = usize::MAX;
        let mut type_call_cache: *const () = std::ptr::null();
        let call_depth_cell: *const std::cell::Cell<usize> = call_depth_cell();

        'vm: loop {
            // Re-derive the active frame's `code` from `code_ptr` (updated on a
            // trampolined frame switch). Zero-cost: a raw-pointer reborrow.
            let code: &crate::bytecode::FnCode = unsafe { &*code_ptr };

            macro_rules! unwind_state {
                () => {
                    UnwindState {
                        regs: &mut regs,
                        cells: &mut cells,
                        pc: &mut pc,
                        code_ptr: &mut code_ptr,
                        num_locals: &mut num_locals,
                        iters: &mut iters,
                        iter_next_cache: &mut iter_next_cache,
                        exc_handlers: &mut exc_handlers,
                        tramp_active_base: &mut tramp_active_base,
                        tramp_base,
                        gen_base,
                        exc_ctx_frame_base,
                        exc_saved_active_frame_base,
                        call_depth_cell,
                    }
                };
            }
            macro_rules! tramp_return {
                ($v:expr) => {{
                    let __v = $v;
                    // A frame object that escaped keeps the position of its
                    // last executed instruction (G12, #4049).
                    if self.vm_frame_caches.is_some() {
                        self.publish_returning_frame_position(code, pc);
                    }
                    if self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS != 0
                        && (self.tramp_stack.len() > tramp_base
                            || self.gen_drive_stack.len() > gen_base)
                        && let Err(__hook_err) =
                            self.vm_hook_function_return(code, FrameExitKind::Return(&__v))
                    {
                        let mut __st = unwind_state!();
                        match self.vm_unwind_error_skip_first_hook(__hook_err, &mut __st) {
                            UnwindOutcome::Resume(__h) => {
                                self.vm_resume_frame_base_env(&frame_base_env);
                                pc = __h;
                                continue 'vm;
                            }
                            UnwindOutcome::Continue(__h) => {
                                pc = __h;
                                continue 'vm;
                            }
                            UnwindOutcome::Escape(__err) => return Err(__err),
                        }
                    }
                    let mut __st = unwind_state!();
                    match self.vm_tramp_return(__v, &mut __st) {
                        None => continue 'vm,
                        Some(__ret) => return Ok(FrameOutcome::Returned(__ret)),
                    }
                }};
            }
            macro_rules! tramp_unwind_err {
                ($e:expr) => {{
                    let mut __st = unwind_state!();
                    match self.vm_unwind_error($e, &mut __st) {
                        UnwindOutcome::Resume(__h) => {
                            self.vm_resume_frame_base_env(&frame_base_env);
                            pc = __h;
                            continue 'vm;
                        }
                        UnwindOutcome::Continue(__h) => {
                            pc = __h;
                            continue 'vm;
                        }
                        UnwindOutcome::Escape(__err) => return Err(__err),
                    }
                }};
            }
            macro_rules! vm_try {
                ($expr:expr) => {
                    match $expr {
                        Ok(v) => v,
                        Err(e) => {
                            let mut __st = unwind_state!();
                            match self.vm_handle_or_unwind_error(
                                e,
                                code,
                                &frame_base_env,
                                &mut __st,
                            ) {
                                UnwindOutcome::Resume(__h) | UnwindOutcome::Continue(__h) => {
                                    pc = __h;
                                    continue 'vm;
                                }
                                UnwindOutcome::Escape(__err) => return Err(__err),
                            }
                        }
                    }
                };
            }
            macro_rules! tramp_finish_err {
                ($err:expr, $mode:expr) => {{
                    match self.vm_tramp_finish_error(
                        $err,
                        $mode,
                        &frame_base_env,
                        &mut unwind_state!(),
                    ) {
                        UnwindOutcome::Resume(__h) | UnwindOutcome::Continue(__h) => {
                            pc = __h;
                            continue 'vm;
                        }
                        UnwindOutcome::Escape(__err) => return Err(__err),
                    }
                }};
            }
            macro_rules! tramp_finish {
                ($res:expr) => {
                    match $res {
                        Ok(TrampEnter::Entered) => continue 'vm,
                        Ok(TrampEnter::Fallback(__v)) => __v,
                        Ok(TrampEnter::UnwindErr(__err)) => tramp_finish_err!(__err, 1),
                        Ok(TrampEnter::VmErr(__err)) => tramp_finish_err!(__err, 2),
                        Err(__err) => tramp_finish_err!(__err, 0),
                    }
                };
            }
            macro_rules! vm_yield {
                ($yielded:expr, $resume_pc:expr, $yield_dst:expr) => {{
                    let __yielded = $yielded;
                    let __resume_pc = $resume_pc;
                    // Resolved to a line only if a `throw()` needs it (#3638).
                    let __yield_pc = pc.wrapping_sub(1) as u32;
                    if self.gen_drive_stack.len() > gen_base
                        && self
                            .gen_drive_stack
                            .last()
                            .is_some_and(|__g| __g.tramp_floor as usize == self.tramp_stack.len())
                    {
                        if self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS != 0
                            && let Err(__hook_err) =
                                self.vm_hook_function_return(code, FrameExitKind::Yield(&__yielded))
                        {
                            let mut __st = unwind_state!();
                            match self.vm_unwind_error_skip_first_hook(__hook_err, &mut __st) {
                                UnwindOutcome::Resume(__h) => {
                                    self.vm_resume_frame_base_env(&frame_base_env);
                                    pc = __h;
                                    continue 'vm;
                                }
                                UnwindOutcome::Continue(__h) => {
                                    pc = __h;
                                    continue 'vm;
                                }
                                UnwindOutcome::Escape(__err) => return Err(__err),
                            }
                        }
                        let mut __st = unwind_state!();
                        self.vm_gen_drive_yield(
                            __yielded,
                            __resume_pc,
                            $yield_dst,
                            __yield_pc,
                            &mut __st,
                        );
                        continue 'vm;
                    }
                    return Ok(self.vm_native_yield(
                        __yielded,
                        __resume_pc,
                        $yield_dst,
                        __yield_pc,
                        exc_ctx_frame_base,
                        exc_saved_active_frame_base,
                        &mut iters,
                        &mut exc_handlers,
                    ));
                }};
            }
            macro_rules! pool_get {
                ($pool:expr, $idx:expr, $tag:literal) => {
                    vm_try!(vm_pool_get(&($pool), $idx, $tag))
                };
            }
            macro_rules! jump_pc {
                ($offset:expr) => {
                    match vm_jump_pc(pc, $offset, code) {
                        Ok(__pc) => __pc,
                        Err(__err) => {
                            if self.tramp_stack.len() > tramp_base
                                || self.gen_drive_stack.len() > gen_base
                            {
                                tramp_unwind_err!(__err);
                            }
                            return Err(__err);
                        }
                    }
                };
            }
            macro_rules! cond_jump {
                ($cond:expr, $want:expr, $offset:expr) => {{
                    if let Some(c) = try_scalar_truthiness_fast(&regs[$cond as usize]) {
                        if c == $want {
                            pc = jump_pc!($offset);
                        }
                        continue;
                    }
                    let cond_val = vm_try!(vm_read(&regs, $cond, num_locals));
                    if vm_try!(self.truthy_value(&cond_val)) == $want {
                        pc = jump_pc!($offset);
                    }
                }};
            }
            macro_rules! cmp_jump {
                ($lhs:expr, $op:expr, $rhs:expr, $want:expr, $offset:expr) => {{
                    if let Some(c) =
                        try_integer_compare_fast(&regs[$lhs as usize], &regs[$rhs as usize], $op)
                    {
                        if c == $want {
                            pc = jump_pc!($offset);
                        }
                        continue;
                    }
                    if vm_try!(self.exec_cmp_jump_slow(&regs, $lhs, $op, $rhs, num_locals)) == $want
                    {
                        pc = jump_pc!($offset);
                    }
                }};
            }
            macro_rules! cmp_jump_const {
                ($lhs:expr, $op:expr, $const_idx:expr, $want:expr, $offset:expr) => {{
                    let cv = pool_get!(code.consts, $const_idx, "const");
                    if let Some(c) = try_constant_compare_fast(&regs[$lhs as usize], cv, $op) {
                        if c == $want {
                            pc = jump_pc!($offset);
                        }
                        continue;
                    }
                    if vm_try!(self.exec_cmp_jump_const_slow(&regs, $lhs, $op, cv, num_locals))
                        == $want
                    {
                        pc = jump_pc!($offset);
                    }
                }};
            }

            if let Some(e) = pending_inject.take() {
                match self.vm_handle_pending_inject(
                    e,
                    code,
                    pc,
                    &mut exc_handlers,
                    exc_ctx_frame_base,
                    exc_saved_active_frame_base,
                ) {
                    UnwindOutcome::Resume(h) | UnwindOutcome::Continue(h) => {
                        pc = h;
                        continue 'vm;
                    }
                    UnwindOutcome::Escape(err) => return Err(err),
                }
            }
            let Some(insn) = code.insns.get(pc) else {
                if pc == code.insns.len() {
                    tramp_return!(Value::none());
                }
                // A constructor frame's `__init__` returned a value (#3567):
                // its caller is restored, so raise at the caller's call
                // instruction exactly as a failed call would.
                if pc == VM_PC_PENDING_RAISE
                    && let Some((err, resume_pc)) = self.cold.pending_caller_raise.take()
                {
                    pc = resume_pc;
                    vm_try!(Err::<(), _>(err));
                    unreachable!();
                }
                // A cached binary-operator dunder returned NotImplemented
                // (#3572): finish the caller's `BinOp` through the rest of the
                // generic chain, with every frame state the caller's again.
                if pc == VM_PC_PENDING_BINARY_RESUME
                    && let Some(resume_pc) = self.cold.pending_binary_resume.take()
                {
                    pc = resume_pc;
                    vm_try!(self.exec_binop_resume_after_dunder(&mut regs, code, pc, num_locals));
                    continue 'vm;
                }
                let err = vm_oob_pc_err(pc, code);
                if self.tramp_stack.len() > tramp_base || self.gen_drive_stack.len() > gen_base {
                    tramp_unwind_err!(err);
                }
                return Err(err);
            };
            let hooks = self.vm_hooks_flags;
            if hooks & VM_HOOK_STEP_MASK != 0 {
                // With only `weakref` / `__del__` armed, visit the cold safepoint
                // just when a temporary can die here, a callback is queued, or
                // the safepoint was switched on since this activation last ran it.
                let epoch = self.cold.safepoint_epoch;
                if safepoint_epoch != epoch
                    || hooks & VM_HOOK_EVERY_STEP_MASK != 0
                    || self.vm_safepoint_due(code, pc, &mut regs)
                {
                    if let Some(jump) = vm_try!(self.vm_dispatch_step_hooks(
                        code,
                        pc,
                        regs.non_null_ptr(),
                        regs.len(),
                        num_locals,
                        safepoint_epoch != epoch,
                        &mut iters,
                    )) {
                        for slot in jump.clear_iter_slots {
                            if let Some(iter_slot) = iters.get_mut(slot as usize) {
                                *iter_slot = None;
                            }
                        }
                        for _ in 0..jump.exc_ctx_pops {
                            self.exec_pop_exc_context(
                                exc_ctx_frame_base,
                                exc_saved_active_frame_base,
                            );
                        }
                        for _ in 0..jump.end_except_pops {
                            self.exec_end_except(exc_ctx_frame_base, exc_saved_active_frame_base);
                        }
                        pc = jump.target_pc;
                        continue 'vm;
                    }
                    // Only the activation's base frame is known released; a caller
                    // frame below stays stale until control returns to it.
                    if self.tramp_stack.len() == tramp_base
                        && self.gen_drive_stack.len() == gen_base
                    {
                        safepoint_epoch = epoch;
                    }
                }
            }
            pc += 1;

            match insn {
                // ── Hot loads & moves ────────────────────────────────────
                Insn::LoadConst(dst, idx) => {
                    regs[*dst as usize] = pool_get!(code.consts, *idx, "const").clone();
                }
                Insn::LoadGlobal(dst, name_idx) => {
                    regs[*dst as usize] = vm_try!(self.load_global_cached(code, *name_idx));
                }
                Insn::StoreGlobal(name_idx, src) => {
                    let val = vm_try!(vm_read(&regs, *src, num_locals));
                    vm_try!(self.store_global_cached(code, *name_idx, val));
                }
                Insn::LoadCell(dst, cell_idx) => match cells.as_slice()[*cell_idx as usize].get() {
                    Some(val) => regs[*dst as usize] = val,
                    None => vm_try!(Err(vm_cell_unbound_err(code, *cell_idx))),
                },
                Insn::StoreCell(cell_idx, src) => {
                    let val = vm_try!(vm_read(&regs, *src, num_locals));
                    cells.as_slice()[*cell_idx as usize].set(val);
                }
                Insn::LoadNone(dst) => regs[*dst as usize] = Value::none(),
                Insn::Move(dst, src) => {
                    regs[*dst as usize] = vm_try!(vm_read(&regs, *src, num_locals));
                }

                // ── Hot arithmetic, logic & indexing ─────────────────────
                Insn::BinOp(dst, lhs, op, rhs) => {
                    if let Some(function) = vm_try!(
                        self.exec_binop(&mut regs, code, pc, *dst, *lhs, *op, *rhs, num_locals)
                    ) {
                        // Cached user-class dunder (#3572).
                        tramp_finish!(self.vm_binop_user_dunder(
                            &function,
                            *dst,
                            *lhs,
                            *op,
                            *rhs,
                            &mut unwind_state!(),
                        ));
                    }
                }
                Insn::BinOpInPlace(dst, lhs, op, rhs) => {
                    vm_try!(self.exec_binop_in_place(&mut regs, *dst, *lhs, *op, *rhs, num_locals));
                }
                Insn::BinOpConst(dst, lhs, op, const_idx, is_aug) => {
                    let constant = pool_get!(code.consts, *const_idx, "const");
                    vm_try!(self.exec_binop_const(
                        &mut regs, *dst, *lhs, *op, constant, *is_aug, num_locals,
                    ));
                }
                Insn::BinOpImm(dst, lhs, op, imm, is_aug) => {
                    vm_try!(self.exec_binop_immediate(
                        &mut regs, *dst, *lhs, *op, *imm, *is_aug, num_locals,
                    ));
                }
                Insn::Unpack(base, src, n) => {
                    if !try_unpack_exact_inline(&mut regs, *base, *src, *n) {
                        vm_try!(self.exec_unpack(&mut regs, *base, *src, *n, num_locals));
                    }
                }
                Insn::UnaryOp(dst, op, src) => {
                    let value = vm_try!(vm_read(&regs, *src, num_locals));
                    if let Some(result) = try_tagged_int_unary!(value, *op) {
                        regs[*dst as usize] = result;
                        continue 'vm;
                    }
                    regs[*dst as usize] = vm_try!(self.eval_unary(value, *op));
                }
                Insn::Concat { dst, base, count } => {
                    regs[*dst as usize] =
                        vm_try!(self.eval_concat_fast(&regs, *base, *count, num_locals));
                }
                Insn::GetAttr(dst, obj, name_idx) => {
                    if let Some((fget, recv)) = vm_try!(self.exec_get_attr_or_property(
                        &mut regs, code, pc, *dst, *obj, *name_idx, num_locals,
                    )) {
                        // Cached plain `@property` getter (#3825, #4216): move
                        // owned `fget` straight into the call trampoline (zero
                        // extra `Rc` clone/drop) instead of opening a nested
                        // native VM frame.
                        if fget.self_bind.is_none()
                            && vm_tramp_arity_may_fit(fget.trampoline_arity.get(), 1)
                        {
                            tramp_finish!(self.vm_tramp_try_method_owned(
                                *dst,
                                fget,
                                recv,
                                0,
                                0,
                                &mut unwind_state!(),
                            ));
                            vm_try!(self.vm_exec_get_attr_property_fallback(
                                &mut regs, code, pc, *dst, *obj, *name_idx, num_locals,
                            ));
                        } else {
                            regs[*dst as usize] = vm_try!(self.call_property_getter_slow(
                                fget,
                                recv,
                                regs.non_null_ptr().as_ptr(),
                                code.line_at(pc - 1),
                            ));
                        }
                    }
                }
                Insn::SetAttr(obj, name_idx, val) => {
                    vm_try!(
                        self.exec_set_attr(&mut regs, code, pc, *obj, *name_idx, *val, num_locals)
                    );
                }
                Insn::GetItem(dst, obj, idx) => {
                    // Exact dict with a key whose lookup cannot run Python
                    // code (#3722): probe the registers in place.
                    if let Some(val) =
                        try_exact_dict_get_item(&regs[*obj as usize], &regs[*idx as usize])
                    {
                        regs[*dst as usize] = val;
                        continue 'vm;
                    }
                    if regs[*obj as usize]
                        .as_some()
                        .is_some_and(|v| v.as_py_instance_rc().is_some())
                    {
                        // Cached user-class `__getitem__` (#3572) or canonical
                        // `collections.defaultdict` fast path (#3633).
                        if let Some(val) = tramp_finish!(self.vm_get_item_user_dunder(
                            code,
                            *dst,
                            *obj,
                            *idx,
                            &mut unwind_state!(),
                        )) {
                            regs[*dst as usize] = val;
                            continue 'vm;
                        }
                    }
                    regs[*dst as usize] =
                        vm_try!(self.exec_get_item(&regs, num_locals, *obj, *idx));
                }
                Insn::GetSlice(dst, obj, base) => {
                    regs[*dst as usize] =
                        vm_try!(self.exec_get_slice(&regs, num_locals, *obj, *base));
                }
                Insn::SetItem(obj, idx, val) => {
                    vm_try!(self.exec_set_item_site(
                        code,
                        pc - 1,
                        &mut regs,
                        num_locals,
                        *obj,
                        *idx,
                        *val,
                    ));
                }

                // ── Hot control flow & specialized guards ────────────────
                Insn::Jump(offset) => pc = jump_pc!(*offset),
                Insn::JumpIfFalse(cond, offset) => cond_jump!(*cond, false, *offset),
                Insn::JumpIfTrue(cond, offset) => cond_jump!(*cond, true, *offset),
                Insn::CmpJumpIfFalse(lhs, op, rhs, offset) => {
                    cmp_jump!(*lhs, *op, *rhs, false, *offset);
                }
                Insn::CmpJumpIfTrue(lhs, op, rhs, offset) => {
                    cmp_jump!(*lhs, *op, *rhs, true, *offset);
                }
                Insn::CmpJumpIfFalseConst(lhs, op, const_idx, offset) => {
                    cmp_jump_const!(*lhs, *op, *const_idx, false, *offset);
                }
                Insn::CmpJumpIfTrueConst(lhs, op, const_idx, offset) => {
                    cmp_jump_const!(*lhs, *op, *const_idx, true, *offset);
                }
                Insn::CountCmpJumpTrue(var, op, stop, imm, offset) => {
                    vm_try!(self.exec_binop_immediate(
                        &mut regs,
                        *var,
                        *var,
                        crate::ast::BinaryOp::Add,
                        *imm,
                        true,
                        num_locals,
                    ));
                    cmp_jump!(*var, *op, *stop, true, *offset);
                }
                Insn::CountCmpJumpFalse(var, op, stop, imm, offset) => {
                    vm_try!(self.exec_binop_immediate(
                        &mut regs,
                        *var,
                        *var,
                        crate::ast::BinaryOp::Add,
                        *imm,
                        true,
                        num_locals,
                    ));
                    cmp_jump!(*var, *op, *stop, false, *offset);
                }
                Insn::JumpIfNotInt(..)
                | Insn::JumpIfNotSeq(..)
                | Insn::JumpIfIterNotIntRange(..)
                | Insn::JumpIfIterNotIntRangeExact(..)
                | Insn::JumpIfIterNotIndexedSeq(..)
                | Insn::JumpIfIterNotPairCursor(..)
                | Insn::JumpIfIterNotEnumerate(..)
                | Insn::JumpIfNotBuiltinLen(..) => {
                    if let Some(offset) = Self::eval_entry_guard_jump(
                        insn,
                        code,
                        &regs,
                        &iters,
                        self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS != 0,
                    ) {
                        pc = jump_pc!(offset);
                    }
                }
                Insn::LenSeqOrExit(dst, seq, offset) => {
                    match try_builtin_sequence_len(&regs[*seq as usize]) {
                        Some(length) => regs[*dst as usize] = Value::int(length),
                        None => pc = jump_pc!(*offset),
                    }
                }
                Insn::GetItemSeqIntOrExit(dst, obj, idx, offset) => {
                    match try_indexed_sequence_int_element(
                        &regs[*obj as usize],
                        &regs[*idx as usize],
                    ) {
                        Some(element) => regs[*dst as usize] = element,
                        None => pc = jump_pc!(i32::from(*offset)),
                    }
                }
                Insn::CallInlineBinOp(desc_idx, skip) => {
                    let desc = code.descs[*desc_idx as usize].as_call_inline_binop();
                    if self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS == 0
                        && self.exec_call_inline_binop(
                            &mut regs,
                            code,
                            desc.callee,
                            desc.dst,
                            desc.a,
                            desc.op,
                            desc.b,
                            desc.proto,
                            call_depth_cell,
                        )
                    {
                        pc = jump_pc!(*skip);
                    }
                }
                Insn::SetupExcept(offset) => exc_handlers.push(jump_pc!(*offset)),
                Insn::PopExcept => {
                    exc_handlers.pop();
                }

                // ── Hot calls ────────────────────────────────────────────
                Insn::Call(func_reg, argc) => {
                    if regs[*func_reg as usize].is_unset() {
                        let owned = vm_read(&regs, *func_reg, num_locals);
                        vm_try!(owned);
                        unreachable!();
                    }
                    enum CallFastCallee {
                        User(Rc<pyrust_core::UserFunction>),
                        Builtin(&'static str),
                        PyClass(usize),
                        BuiltinObject(*const std::cell::RefCell<Box<dyn std::any::Any>>),
                        BoundMethod,
                        Other,
                    }
                    let fast_callee = match regs[*func_reg as usize].kind() {
                        ValueKind::UserFunction(f) => CallFastCallee::User(Rc::clone(f)),
                        ValueKind::BuiltinFunction(name) => CallFastCallee::Builtin(name),
                        ValueKind::PyClass(class) if self.vm_hooks_flags & VM_HOOK_PROFILE == 0 => {
                            CallFastCallee::PyClass(Rc::as_ptr(class) as usize)
                        }
                        ValueKind::BuiltinObject { state, .. }
                            if self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS == 0 =>
                        {
                            CallFastCallee::BuiltinObject(Rc::as_ptr(state))
                        }
                        ValueKind::BoundMethod { .. } => CallFastCallee::BoundMethod,
                        _ => CallFastCallee::Other,
                    };
                    match fast_callee {
                        CallFastCallee::User(f) => {
                            let f = tramp_finish!(self.vm_tramp_try_user_fn(
                                *func_reg,
                                *argc,
                                f,
                                &mut unwind_state!(),
                            ));
                            // `*args` / `**kwargs` callee (#3637): enter it on the
                            // trampoline, else a `*args`-only one (#3422) binds
                            // straight from the argument registers.
                            if Self::has_variadic_param(&f) {
                                tramp_finish!(self.vm_tramp_try_variadic(
                                    *func_reg,
                                    &f,
                                    None,
                                    *func_reg + 1,
                                    *argc,
                                    &mut unwind_state!(),
                                ));
                            }
                            if Self::is_varargs_positional_callee(&f) {
                                regs[*func_reg as usize] =
                                    vm_try!(self.call_varargs_positional_from_regs(
                                        &regs,
                                        num_locals,
                                        *func_reg,
                                        *argc,
                                        &f,
                                        None,
                                        code,
                                        pc - 1,
                                    ));
                                continue 'vm;
                            }
                            regs[*func_reg as usize] = vm_try!(self.call_positional_cached(
                                &mut regs,
                                num_locals,
                                *func_reg,
                                *argc,
                                Value::user_function(f),
                                code,
                                pc - 1,
                                PositionalCallCacheProbe::Probed(BuiltinCallProbe::Uncacheable),
                            ));
                            continue 'vm;
                        }
                        CallFastCallee::Builtin(builtin_name) => {
                            // Zero-dispatch fast path for canonical 1-arg and
                            // 2-arg builtins (`len`, `id`, `isinstance`) when
                            // `sys.setprofile` is inactive (#2956 / #3679 / #3820).
                            if self.vm_hooks_flags & VM_HOOK_PROFILE == 0 {
                                if *argc == 1
                                    && let Some(argument) = regs.get((*func_reg as usize) + 1)
                                    && let Some(result) =
                                        self.try_direct_unary_builtin_call(builtin_name, argument)
                                {
                                    regs[*func_reg as usize] = result;
                                    continue 'vm;
                                }
                                if *argc == 2
                                    && let Some(args) =
                                        regs.get((*func_reg as usize) + 1..(*func_reg as usize) + 3)
                                    && let Some(result) = Self::try_direct_binary_builtin_call(
                                        builtin_name,
                                        &args[0],
                                        &args[1],
                                    )
                                {
                                    regs[*func_reg as usize] = result;
                                    continue 'vm;
                                }
                            }
                            // Canonical `next(g)` / `next(g, default)` (#3638):
                            // a plain generator resumes on the generator
                            // trampoline.
                            if builtin_name == "next"
                                && (*argc == 1 || *argc == 2)
                                && is_plain_generator_value(&regs[(*func_reg + 1) as usize])
                            {
                                let mut st = unwind_state!();
                                match vm_try!(self.vm_exec_next_call(*func_reg, *argc, &mut st)) {
                                    NextCallOutcome::Driving => continue 'vm,
                                    NextCallOutcome::Done(value) => {
                                        regs[*func_reg as usize] = value;
                                        continue 'vm;
                                    }
                                    NextCallOutcome::Generic => {}
                                }
                            }
                        }
                        CallFastCallee::PyClass(class_ptr) => {
                            // Zero-dispatch fast path for canonical 1-arg
                            // `type(x)` / `str(x)` / `bool(x)` when
                            // `sys.setprofile` is inactive (#4029).
                            if *argc == 1
                                && let Some(argument) = regs.get((*func_reg as usize) + 1)
                                && let Some(result) = Self::try_direct_unary_type_call_cached(
                                    &mut type_call_cache,
                                    class_ptr,
                                    argument,
                                )
                            {
                                regs[*func_reg as usize] = result;
                                continue 'vm;
                            }
                            // Unified single-borrow fast path for planned
                            // exceptions, allocation-only classes, native
                            // register-window constructors, primitive
                            // vectorcalls, and planned Python `__init__`
                            // across all arities (#4221).
                            match vm_try!(self.try_exec_py_class_call_window(
                                &regs,
                                num_locals,
                                *func_reg,
                                *argc,
                                code,
                                pc - 1,
                            )) {
                                super::fast_path::PyClassCallOutcome::Done(value) => {
                                    regs[*func_reg as usize] = value;
                                    continue 'vm;
                                }
                                super::fast_path::PyClassCallOutcome::PythonInit(plan) => {
                                    tramp_finish!(self.vm_tramp_try_plain_class_init_from_reg(
                                        *func_reg,
                                        *argc,
                                        &plan,
                                        &mut unwind_state!(),
                                    ));
                                }
                                super::fast_path::PyClassCallOutcome::Miss => {}
                            }
                        }
                        CallFastCallee::BuiltinObject(state_ptr) => {
                            use super::fast_path::BoundObjectCallOutcome;

                            let outcome = match self.try_exec_bound_object_call(
                                &regs,
                                num_locals,
                                *func_reg,
                                *argc,
                                state_ptr,
                                code,
                                pc - 1,
                            ) {
                                Ok(BoundObjectCallOutcome::Done(value)) => Ok(Some(value)),
                                Ok(BoundObjectCallOutcome::GenSend) => {
                                    let mut st = unwind_state!();
                                    match self.vm_try_enter_bound_send_drive(
                                        *func_reg,
                                        *func_reg + 1,
                                        state_ptr,
                                        &mut st,
                                    ) {
                                        Ok(true) => continue 'vm,
                                        Ok(false) => Ok(None),
                                        Err(err) => Err(err),
                                    }
                                }
                                Ok(BoundObjectCallOutcome::Miss) => Ok(None),
                                Err(err) => Err(err),
                            };
                            if let Some(value) = vm_try!(outcome) {
                                regs[*func_reg as usize] = value;
                                continue 'vm;
                            }
                        }
                        CallFastCallee::BoundMethod => {
                            tramp_finish!(self.vm_exec_bound_method_call(
                                code,
                                *func_reg,
                                *argc,
                                &mut unwind_state!(),
                            ));
                            continue 'vm;
                        }
                        CallFastCallee::Other => {}
                    }
                    let probe = {
                        let function = &regs[*func_reg as usize];
                        let profile_disabled = self.vm_hooks_flags & VM_HOOK_PROFILE == 0;
                        let argument_base = (*func_reg + 1) as usize;
                        let argument_end = argument_base + *argc as usize;
                        match Self::probe_builtin_vectorcall(
                            code,
                            pc - 1,
                            function,
                            &(*regs)[argument_base..argument_end],
                        ) {
                            BuiltinCallProbe::Vector(dispatch) if profile_disabled => {
                                PlainCallProbe::Fast(dispatch)
                            }
                            cache_probe => PlainCallProbe::Slow {
                                function: function.clone(),
                                cache_probe: if profile_disabled {
                                    cache_probe
                                } else {
                                    BuiltinCallProbe::Uncacheable
                                },
                            },
                        }
                    };
                    let (func_val, cache_probe) = match probe {
                        PlainCallProbe::Fast(dispatch) => {
                            let base = (*func_reg + 1) as usize;
                            let res = dispatch(self, &(*regs)[base..(base + *argc as usize)]);
                            regs[*func_reg as usize] = vm_try!(res);
                            continue 'vm;
                        }
                        PlainCallProbe::Slow {
                            function,
                            cache_probe,
                        } => (function, cache_probe),
                    };
                    // `Cls(*args)` with a planned Python `__init__` (#3567,
                    // #4216, #4229). Only `PlainClassShape::PythonInit` enters
                    // the Python constructor trampoline; `NativeInit`
                    // (`@dataclass`), `NativeNew`, `NativeInitFast`, and
                    // allocation-only plans never bounce through here.
                    if let BuiltinCallProbe::PlainClass(plan) = &cache_probe
                        && plan.is_python_init()
                        && let ValueKind::PyClass(class) = func_val.kind()
                    {
                        tramp_finish!(self.vm_tramp_try_plain_class_init(
                            *func_reg,
                            *argc,
                            class,
                            plan,
                            &mut unwind_state!(),
                        ));
                    }
                    regs[*func_reg as usize] = vm_try!(self.call_positional_cached(
                        &mut regs,
                        num_locals,
                        *func_reg,
                        *argc,
                        func_val,
                        code,
                        pc - 1,
                        PositionalCallCacheProbe::Probed(cache_probe),
                    ));
                }

                Insn::CallMemo(func_reg, argc) => {
                    tramp_finish!(self.vm_exec_call_memo(
                        code,
                        *func_reg,
                        *argc,
                        &mut unwind_state!(),
                    ));
                }

                Insn::CallReg {
                    dst,
                    func,
                    arg0,
                    arg1,
                    argc,
                } => {
                    let func_reg = u32::from(*func);
                    let mut ops = u64::from(*dst)
                        | (u64::from(*arg0) << 16)
                        | (u64::from(*arg1) << 32)
                        | (u64::from(*argc) << 48);
                    let enter = 'call_reg: {
                        if self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS == 0 {
                            match regs[usize::from(*func)]
                                .as_some()
                                .and_then(Value::as_opaque)
                            {
                                Some(pyrust_core::Opaque::UserFunction(f))
                                    if f.trampoline_arity.get()
                                        < pyrust_core::UserFunction::TRAMPOLINE_PLAIN_LIMIT =>
                                {
                                    let f = Rc::clone(f);
                                    break 'call_reg self.vm_tramp_try_call_reg_user_fn(
                                        ops,
                                        func_reg,
                                        f,
                                        &mut unwind_state!(),
                                    );
                                }
                                Some(pyrust_core::Opaque::BoundMethod { .. }) => {
                                    break 'call_reg self.vm_tramp_try_call_reg_bound_method(
                                        ops,
                                        func_reg,
                                        &mut unwind_state!(),
                                    );
                                }
                                Some(pyrust_core::Opaque::BuiltinObject { state, .. }) => {
                                    let state_ptr = Rc::as_ptr(state);
                                    match vm_try!(self.try_exec_bound_object_call_reg(
                                        &mut regs,
                                        ops,
                                        func_reg,
                                        num_locals,
                                        state_ptr,
                                        code,
                                        pc - 1,
                                    )) {
                                        super::fast_path::BoundObjectRegStatus::Done => {
                                            continue 'vm;
                                        }
                                        super::fast_path::BoundObjectRegStatus::GenSend => {
                                            ops |= 1u64 << 56;
                                        }
                                        super::fast_path::BoundObjectRegStatus::Miss => {}
                                    }
                                }
                                Some(pyrust_core::Opaque::PyClass(class)) => {
                                    if *argc == 1 {
                                        let class_ptr = Rc::as_ptr(class) as usize;
                                        let result = Self::try_call_reg_unary_type_fast(
                                            &mut type_call_cache,
                                            class_ptr,
                                            &regs[usize::from(*arg0)],
                                        );
                                        if !result.is_unset() {
                                            regs[usize::from(*dst)].assign_fast(result);
                                            continue 'vm;
                                        }
                                    }
                                    break 'call_reg self.vm_exec_call_reg_py_class(
                                        ops,
                                        func_reg,
                                        &mut unwind_state!(),
                                    );
                                }
                                _ => {}
                            }
                        }
                        self.vm_exec_call_reg(
                            ops,
                            func_reg,
                            &mut type_call_cache,
                            &mut unwind_state!(),
                        )
                    };
                    tramp_finish!(enter);
                }

                Insn::CallMethod {
                    dst,
                    obj,
                    name_idx,
                    args_base,
                    nargs,
                } => {
                    // Container-first dispatch (#4200): exact builtin containers
                    // and scalars (`list`, `str`, `tuple`, `dict`, `set`,
                    // `bytes`, `int`, `float`, …) bypass all instance/class/
                    // generator/module checks and route straight to
                    // `exec_call_method`.
                    match regs[*obj as usize].as_some().and_then(Value::as_opaque) {
                        Some(pyrust_core::Opaque::PyInstance(inst_rc)) => {
                            use super::fast_path::InstanceCallMethodFast;

                            match vm_try!(self.resolve_or_exec_instance_call_method(
                                &regs,
                                num_locals,
                                *obj,
                                inst_rc,
                                *name_idx,
                                *args_base,
                                *nargs,
                                code,
                                pc - 1,
                            )) {
                                InstanceCallMethodFast::TrampMethod(f) => {
                                    if vm_tramp_arity_may_fit(
                                        f.trampoline_arity.get(),
                                        (*nargs as usize) + 1,
                                    ) {
                                        let recv = regs[*obj as usize].clone();
                                        tramp_finish!(self.vm_tramp_try_method_owned(
                                            *dst,
                                            f,
                                            recv,
                                            *args_base,
                                            *nargs,
                                            &mut unwind_state!(),
                                        ));
                                    } else if Self::has_variadic_param(&f) {
                                        // `o.m(x, y)` on `def m(self, *a, **k)` (#3637).
                                        tramp_finish!(self.vm_tramp_try_variadic(
                                            *dst,
                                            &f,
                                            Some(regs[*obj as usize].clone()),
                                            *args_base,
                                            *nargs,
                                            &mut unwind_state!(),
                                        ));
                                    }
                                }
                                InstanceCallMethodFast::Done(value) => {
                                    regs[*dst as usize] = value;
                                    continue 'vm;
                                }
                                InstanceCallMethodFast::Fallback => {}
                            }
                        }
                        Some(pyrust_core::Opaque::PyClass(class)) => {
                            if *nargs != 0
                                && let Some(f) =
                                    self.resolve_class_function_cached_class(class, code, pc - 1)
                                && vm_tramp_arity_may_fit(f.trampoline_arity.get(), *nargs as usize)
                                && let Ok(first) = vm_read(&regs, *args_base, num_locals)
                            {
                                // `Base.f(o, x)` (#3568): a plain function call whose
                                // first argument plays `self`; bind it like a bound
                                // method with the explicit first argument.
                                tramp_finish!(self.vm_tramp_try_method_owned(
                                    *dst,
                                    f,
                                    first,
                                    *args_base + 1,
                                    *nargs - 1,
                                    &mut unwind_state!(),
                                ));
                            }
                        }
                        Some(pyrust_core::Opaque::Generator(state)) => {
                            if *nargs == 1
                                && state.kind() == pyrust_core::GeneratorKind::Generator
                                && code
                                    .names
                                    .get(*name_idx as usize)
                                    .is_some_and(|n| is_generator_send_method(n))
                            {
                                // `g.send(v)` on a plain generator (#3638).
                                let mut st = unwind_state!();
                                if vm_try!(
                                    self.vm_try_enter_send_drive(*dst, *obj, *args_base, &mut st)
                                ) {
                                    continue 'vm;
                                }
                            }
                        }
                        Some(pyrust_core::Opaque::PyModule(_)) => {
                            // Native-module `module.Class(...)` / `module.func(...)`
                            // inline cache (#4107), kept out of line so
                            // `run_bytecode_inner_impl` keeps its stack frame size.
                            #[inline(never)]
                            #[allow(clippy::too_many_arguments)]
                            fn vm_exec_module_call_method(
                                interp: &mut Interpreter,
                                code: &crate::bytecode::FnCode,
                                dst: crate::bytecode::Reg,
                                obj: crate::bytecode::Reg,
                                args_base: crate::bytecode::Reg,
                                nargs: u8,
                                call_site_pc: usize,
                                st: &mut UnwindState,
                            ) -> Result<TrampEnter<bool>> {
                                use super::fast_path::ModuleCallMethodOutcome;

                                let num_locals = *st.num_locals;
                                match interp.try_exec_module_call_method(
                                    st.regs,
                                    num_locals,
                                    dst,
                                    obj,
                                    args_base,
                                    nargs,
                                    code,
                                    call_site_pc,
                                ) {
                                    Ok(ModuleCallMethodOutcome::Done(value)) => {
                                        st.regs[dst as usize] = value;
                                        Ok(TrampEnter::Fallback(true))
                                    }
                                    Ok(ModuleCallMethodOutcome::TrampUserFn(f)) => {
                                        if nargs == 0
                                            && vm_tramp_arity_may_fit(f.trampoline_arity.get(), 0)
                                        {
                                            match interp.vm_tramp_try_user_fn(dst, 0, f, st)? {
                                                TrampEnter::Entered => {
                                                    return Ok(TrampEnter::Entered);
                                                }
                                                TrampEnter::UnwindErr(err) => {
                                                    return Ok(TrampEnter::UnwindErr(err));
                                                }
                                                TrampEnter::VmErr(err) => {
                                                    return Ok(TrampEnter::VmErr(err));
                                                }
                                                TrampEnter::Fallback(_) => {}
                                            }
                                        } else if nargs != 0
                                            && f.self_bind.is_none()
                                            && vm_tramp_arity_may_fit(
                                                f.trampoline_arity.get(),
                                                nargs as usize,
                                            )
                                        {
                                            let first =
                                                match vm_read(st.regs, args_base, num_locals) {
                                                    Ok(value) => value,
                                                    Err(err) => return Ok(TrampEnter::VmErr(err)),
                                                };
                                            match interp.vm_tramp_try_method_owned(
                                                dst,
                                                f,
                                                first,
                                                args_base + 1,
                                                nargs - 1,
                                                st,
                                            )? {
                                                TrampEnter::Entered => {
                                                    return Ok(TrampEnter::Entered);
                                                }
                                                TrampEnter::UnwindErr(err) => {
                                                    return Ok(TrampEnter::UnwindErr(err));
                                                }
                                                TrampEnter::VmErr(err) => {
                                                    return Ok(TrampEnter::VmErr(err));
                                                }
                                                TrampEnter::Fallback(_) => {}
                                            }
                                        } else if args_base == dst + 1
                                            && vm_tramp_arity_may_fit(
                                                f.trampoline_arity.get(),
                                                nargs as usize,
                                            )
                                        {
                                            match interp.vm_tramp_try_user_fn(dst, nargs, f, st)? {
                                                TrampEnter::Entered => {
                                                    return Ok(TrampEnter::Entered);
                                                }
                                                TrampEnter::UnwindErr(err) => {
                                                    return Ok(TrampEnter::UnwindErr(err));
                                                }
                                                TrampEnter::VmErr(err) => {
                                                    return Ok(TrampEnter::VmErr(err));
                                                }
                                                TrampEnter::Fallback(_) => {}
                                            }
                                        } else if Interpreter::has_variadic_param(&f) {
                                            match interp.vm_tramp_try_variadic(
                                                dst, &f, None, args_base, nargs, st,
                                            )? {
                                                TrampEnter::Entered => {
                                                    return Ok(TrampEnter::Entered);
                                                }
                                                TrampEnter::UnwindErr(err) => {
                                                    return Ok(TrampEnter::UnwindErr(err));
                                                }
                                                TrampEnter::VmErr(err) => {
                                                    return Ok(TrampEnter::VmErr(err));
                                                }
                                                TrampEnter::Fallback(()) => {}
                                            }
                                        }
                                        Ok(TrampEnter::Fallback(false))
                                    }
                                    Ok(ModuleCallMethodOutcome::TrampPlainClass {
                                        class,
                                        plan,
                                    }) => {
                                        if !plan.has_reg_window_fast_path() {
                                            match interp.vm_tramp_try_plain_class_init(
                                                dst, nargs, &class, &plan, st,
                                            )? {
                                                TrampEnter::Entered => {
                                                    return Ok(TrampEnter::Entered);
                                                }
                                                TrampEnter::UnwindErr(err) => {
                                                    return Ok(TrampEnter::UnwindErr(err));
                                                }
                                                TrampEnter::VmErr(err) => {
                                                    return Ok(TrampEnter::VmErr(err));
                                                }
                                                TrampEnter::Fallback(()) => {}
                                            }
                                        }
                                        match interp.exec_module_plain_class_native(
                                            st.regs,
                                            num_locals,
                                            args_base,
                                            nargs,
                                            &class,
                                            &plan,
                                            code,
                                            call_site_pc,
                                        ) {
                                            Ok(value) => {
                                                st.regs[dst as usize] = value;
                                                Ok(TrampEnter::Fallback(true))
                                            }
                                            Err(err) => Ok(TrampEnter::VmErr(err)),
                                        }
                                    }
                                    Ok(ModuleCallMethodOutcome::Miss) => {
                                        Ok(TrampEnter::Fallback(false))
                                    }
                                    Err(err) => Ok(TrampEnter::VmErr(err)),
                                }
                            }
                            if tramp_finish!(vm_exec_module_call_method(
                                self,
                                code,
                                *dst,
                                *obj,
                                *args_base,
                                *nargs,
                                pc - 1,
                                &mut unwind_state!(),
                            )) {
                                continue 'vm;
                            }
                        }
                        _ => {}
                    }
                    let r = self.exec_call_method(
                        &mut regs,
                        num_locals,
                        *dst,
                        *obj,
                        *name_idx,
                        *args_base,
                        *nargs,
                        code,
                        pc - 1,
                    );
                    regs[*dst as usize] = vm_try!(r);
                }

                // Keyword calls on the trampoline through the site's keyword
                // plan (#3591). One out-of-line call keeps the loop small.
                Insn::CallKw { .. } | Insn::CallMethodKw(_) => {
                    tramp_finish!(self.vm_exec_keyword_call(code, insn, &mut unwind_state!()));
                }

                // Fused zero-argument `super().name(...)` (#3424).
                Insn::LoadSuperMethod {
                    func,
                    recv,
                    callee,
                    name_idx,
                } => {
                    if let Some((function, receiver)) =
                        self.try_load_super_method(&regs[*callee as usize], *name_idx, code, pc - 1)
                    {
                        regs[*func as usize] = function;
                        regs[*recv as usize] = receiver;
                        continue 'vm;
                    }
                    let proxy = vm_try!(self.call_super_callee(
                        &mut regs,
                        num_locals,
                        *callee,
                        code,
                        pc - 1,
                    ));
                    regs[*func as usize] = proxy;
                    regs[*recv as usize] = Value::none();
                }
                Insn::CallSuperMethod(desc_idx) => {
                    let desc = *code.descs[*desc_idx as usize].as_call_super_method();
                    if desc.fused_super_name_idx.is_some() {
                        tramp_finish!(self.vm_exec_fused_super_call(desc, &mut unwind_state!()));
                        continue 'vm;
                    }
                    if let Some(function) = Self::resolved_super_method(&regs, desc.func, desc.recv)
                    {
                        if vm_tramp_arity_may_fit(
                            function.trampoline_arity.get(),
                            (desc.nargs as usize) + 1,
                        ) {
                            let receiver = regs[desc.recv as usize].clone();
                            tramp_finish!(self.vm_tramp_try_method_owned(
                                desc.dst,
                                function,
                                receiver,
                                desc.args_base,
                                desc.nargs,
                                &mut unwind_state!(),
                            ));
                        }
                        if let Some(function) =
                            Self::resolved_super_method(&regs, desc.func, desc.recv)
                        {
                            let r = self.call_resolved_super_method(
                                &regs,
                                num_locals,
                                &function,
                                desc.func,
                                desc.recv,
                                desc.args_base,
                                desc.nargs,
                                code,
                                pc - 1,
                            );
                            regs[desc.dst as usize] = vm_try!(r);
                            continue 'vm;
                        }
                    }
                    let r = self.exec_call_method(
                        &mut regs,
                        num_locals,
                        desc.dst,
                        desc.func,
                        desc.name_idx,
                        desc.args_base,
                        desc.nargs,
                        code,
                        pc - 1,
                    );
                    regs[desc.dst as usize] = vm_try!(r);
                }

                // Fused synchronous `with` `__enter__` / `__exit__` (#4033).
                Insn::LoadSpecialForWith {
                    dst,
                    method,
                    obj,
                    name_idx,
                    proto,
                } => {
                    if self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS == 0
                        && let Some(function) = Self::resolve_special_method_cached(
                            &regs,
                            *obj,
                            *name_idx,
                            code,
                            pc - 1,
                        )
                    {
                        regs[*dst as usize] = regs[*obj as usize].clone();
                        regs[*method as usize] = function;
                        continue 'vm;
                    }
                    vm_try!(self.exec_get_attr_for_with(
                        &mut regs, *dst, *obj, *name_idx, *proto, code, pc, num_locals,
                    ));
                    regs[*method as usize] = Value::none();
                }
                Insn::CallSpecialForWith { func, method, argc } => {
                    if let Some(function) = Self::resolved_special_method(&regs, *method)
                        && vm_tramp_arity_may_fit(
                            function.trampoline_arity.get(),
                            (*argc as usize) + 1,
                        )
                    {
                        let receiver = regs[*func as usize].clone();
                        tramp_finish!(self.vm_tramp_try_method_owned(
                            *func,
                            function,
                            receiver,
                            *func + 1,
                            *argc,
                            &mut unwind_state!(),
                        ));
                    }
                    let fallback_resolved = Self::resolved_special_method(&regs, *method);
                    tramp_finish!(self.vm_exec_call_special_generic(
                        code,
                        *func,
                        fallback_resolved,
                        *argc,
                        &mut unwind_state!(),
                    ));
                }

                // ── Hot returns, append, yield & iteration ───────────────
                Insn::Return(src) => tramp_return!(vm_try!(vm_read(&regs, *src, num_locals))),
                Insn::ReturnNone => tramp_return!(Value::none()),
                Insn::ListAppend(list_reg, val_reg) => {
                    let val = vm_try!(vm_read(&regs, *val_reg, num_locals));
                    vm_try!(regs[*list_reg as usize].list_push(val));
                }
                Insn::Yield { src, dst } => {
                    let yielded = vm_try!(vm_read(&regs, *src, num_locals));
                    regs[*dst as usize] = Value::none();
                    // A native consumer draining this very frame in one VM
                    // entry (#3914) takes the value, and the body resumes at
                    // once with the `None` a `next()` sends (already in
                    // `dst`). Only on the leave-the-VM path: a gen-drive
                    // yield is never the drained frame's.
                    if self.gen_drive_stack.len() == gen_base
                        && let Some(sink) = self.cold.collect_sink
                        && sink.frame_regs == regs.non_null_ptr()
                        && self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS == 0
                    {
                        match sink.target {
                            crate::interpreter::CollectTarget::Items(items) => {
                                // SAFETY: `CollectSinkScope` keeps the sink
                                // installed only while its item buffer is
                                // alive and untouched by anything but this
                                // frame's yields.
                                unsafe { (*items.as_ptr()).push(yielded) };
                                continue 'vm;
                            }
                            // `sum()` (#4073) takes only a value it adds
                            // without running Python code; any other value
                            // suspends the frame below.
                            crate::interpreter::CollectTarget::NumericFold(fold) => {
                                // SAFETY: as above, for `sum()`'s accumulator.
                                if unsafe { (*fold.as_ptr()).try_add_fast(&yielded) } {
                                    continue 'vm;
                                }
                            }
                        }
                    }
                    vm_yield!(yielded, pc, *dst);
                }
                Insn::GetIter(slot, src) => {
                    let src_val = vm_try!(vm_read(&regs, *src, num_locals));
                    let slot_idx = *slot as usize;
                    iters[slot_idx] = Some(vm_try!(self.make_loop_iter_state_for_site(
                        src_val,
                        code,
                        pc,
                        *slot,
                        regs.len(),
                    )));
                    if slot_idx < iter_next_cache.len() {
                        iter_next_cache[slot_idx] = None;
                    }
                }
                Insn::ForIter(dst, slot, offset) => match iters[*slot as usize].as_mut() {
                    Some(state) => {
                        match advance_loop_fast_state(state, code, &mut regs, &mut pc, *dst) {
                            LoopFastOutcome::Advanced => {}
                            LoopFastOutcome::Exhausted => pc = jump_pc!(*offset),
                            LoopFastOutcome::Error(error) => vm_try!(Err(error)),
                            LoopFastOutcome::PlainGenerator => {
                                let exit_pc = jump_pc!(*offset);
                                let mut st = unwind_state!();
                                vm_try!(
                                    self.exec_for_iter_plain_gen(*dst, *slot, exit_pc, &mut st)
                                );
                                continue 'vm;
                            }
                            LoopFastOutcome::MapFast => {
                                match vm_try!(self.exec_for_iter_map_fast(state)) {
                                    Some(v) => regs[*dst as usize] = v,
                                    None => pc = jump_pc!(*offset),
                                }
                            }
                            LoopFastOutcome::UserDefined => {
                                let exit_pc = jump_pc!(*offset);
                                let mut st = unwind_state!();
                                vm_try!(
                                    self.exec_for_iter_user_step(*dst, *slot, exit_pc, &mut st,)
                                );
                                continue 'vm;
                            }
                        }
                    }
                    None => pc = jump_pc!(*offset),
                },
                Insn::ForIterBack(dst, slot, offset) => {
                    // Rotated back-edge (#3680): re-enter the loop as if the
                    // header `ForIter` at `body - 1` had run, so errors and
                    // tracebacks see that pc; on exhaustion fall through to
                    // the loop exit right after us.  Only the inline fast
                    // iterator states are stepped here: a user iterator or
                    // drivable generator re-dispatches the header itself
                    // (the unrotated path), keeping `ForIterBack` free of
                    // `UnwindState` / error-path spills so tight `range`/`list`
                    // loops stay neutral (#4133).
                    let exit_pc = pc;
                    pc = jump_pc!(*offset);
                    match iters[*slot as usize].as_mut() {
                        Some(state) => {
                            match advance_loop_fast_state(state, code, &mut regs, &mut pc, *dst) {
                                LoopFastOutcome::Advanced => {}
                                LoopFastOutcome::Exhausted => pc = exit_pc,
                                LoopFastOutcome::Error(error) => vm_try!(Err(error)),
                                LoopFastOutcome::PlainGenerator
                                | LoopFastOutcome::MapFast
                                | LoopFastOutcome::UserDefined => pc -= 1,
                            }
                        }
                        None => pc = exit_pc,
                    }
                }
                Insn::ForIterBackInt(dst, slot, offset) => {
                    // `ForIterBack` fused with the body-start `JumpIfNotInt`
                    // side exit (#3726).  An element that passes the guard
                    // (with no trace/profile hook armed, under which the guard
                    // always exits) resumes past it; anything else lands on
                    // the guard itself, which then side-exits exactly as in
                    // the unfused `ForIterBack` + `JumpIfNotInt` sequence.
                    let exit_pc = pc;
                    pc = jump_pc!(*offset);
                    debug_assert!(
                        matches!(code.insns.get(pc), Some(Insn::JumpIfNotInt(r, _)) if r == dst),
                        "ForIterBackInt must loop onto its body-start int guard"
                    );
                    match iters[*slot as usize].as_mut() {
                        Some(state) => {
                            match advance_loop_fast_state(state, code, &mut regs, &mut pc, *dst) {
                                LoopFastOutcome::Advanced => {
                                    if value_passes_int_guard(&regs[*dst as usize])
                                        && self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS == 0
                                    {
                                        pc += 1;
                                    }
                                }
                                LoopFastOutcome::Exhausted => pc = exit_pc,
                                LoopFastOutcome::Error(error) => vm_try!(Err(error)),
                                LoopFastOutcome::PlainGenerator
                                | LoopFastOutcome::MapFast
                                | LoopFastOutcome::UserDefined => pc -= 1,
                            }
                        }
                        None => pc = exit_pc,
                    }
                }
                Insn::BuildDict(..) | Insn::BuildConstKeyDict { .. } => {
                    vm_try!(self.exec_build_dict_insn(&mut regs, code, insn));
                }
                // Warm builders / formatting / `with` protocol lookup (#4025):
                // promoted out of `exec_cold_insn` so they skip its two cold
                // sub-dispatchers. Each calls the exact same out-of-line helper
                // the cold arm used, with the same `pc` argument.
                Insn::BuildList(dst, base, n) => {
                    regs[*dst as usize] =
                        vm_try!(Self::exec_build_list(&regs, *base, *n, num_locals));
                    // U14e: the core list constructor cannot reach the
                    // interpreter's hook byte, so poll for a due collection.
                    self.poll_gc_due();
                }
                Insn::BuildTuple(dst, base, n) => {
                    regs[*dst as usize] =
                        vm_try!(Self::exec_build_tuple(&regs, *base, *n, num_locals));
                }
                Insn::BuildString(dst, base, n) => {
                    regs[*dst as usize] =
                        vm_try!(Self::exec_build_string(&regs, *base, *n, num_locals));
                }
                Insn::FormatValue(dst, src) => {
                    regs[*dst as usize] = vm_try!(self.exec_format_value(&regs, *src, num_locals));
                }
                Insn::FormatValueSpec(dst, src, spec_r) => {
                    regs[*dst as usize] = vm_try!(self.exec_format_value_spec(
                        &regs,
                        *src,
                        *spec_r,
                        code,
                        pc - 1,
                        num_locals
                    ));
                }
                Insn::GetAttrForWith(dst, obj, name_idx, proto) => {
                    vm_try!(self.exec_get_attr_for_with(
                        &mut regs, *dst, *obj, *name_idx, *proto, code, pc, num_locals,
                    ));
                }
                Insn::CheckLocal(reg, name_idx) => {
                    let name = pool_get!(code.names, *name_idx, "name");
                    vm_try!(self.check_local_binding(&regs[*reg as usize], name));
                }
                Insn::TypeIsGlobal { .. } | Insn::TypeIsGlobalJump { .. } => {
                    let mut jump_off: i32 = 0;
                    vm_try!(self.exec_type_is_global_insn(
                        code,
                        insn,
                        &mut regs,
                        &mut type_call_cache,
                        &mut jump_off,
                    ));
                    if jump_off != 0 {
                        pc = jump_pc!(jump_off);
                    }
                }
                Insn::CallGlobalUnary { .. }
                | Insn::IsInstanceGlobal { .. }
                | Insn::IsSubclassGlobal { .. } => {
                    vm_try!(self.exec_fused_global_builtin_insn(
                        code,
                        insn,
                        &mut regs,
                        &mut type_call_cache,
                    ));
                }
                Insn::DictGetAddStore(desc_idx) => {
                    vm_try!(self.exec_dict_get_add_store_insn(code, *desc_idx, pc - 1, &mut regs));
                }

                // ── Cold/slow opcodes (out-of-line) ──────────────────────
                other => match vm_try!(self.exec_cold_insn(
                    other,
                    code,
                    &mut regs,
                    cells,
                    pc,
                    num_locals,
                    &exc_handlers,
                    exc_ctx_frame_base,
                    exc_saved_active_frame_base,
                )) {
                    ColdInsnOutcome::Continue => {}
                    ColdInsnOutcome::Jump(offset) => pc = jump_pc!(offset),
                    ColdInsnOutcome::YieldFrom { yielded, sent_reg } => {
                        vm_yield!(yielded, pc - 1, sent_reg);
                    }
                    ColdInsnOutcome::ForIterStopIter => {
                        let mut st = unwind_state!();
                        pc = vm_try!(self.vm_for_iter_stop_iter_fast(&mut st));
                    }
                },
            }
        }
    }

    /// Dedicated out-of-line dispatcher for fused `TypeIsGlobal` /
    /// `TypeIsGlobalJump` (#4154, #4200): keeps register spills minimal by
    /// extracting `(arg, type_name_idx, target_name_idx)` once and invoking
    /// `try_exec_type_is_global_fast` once, isolated from `CallGlobalUnary`
    /// and `IsInstanceGlobal`.
    #[inline(never)]
    fn exec_type_is_global_insn(
        &mut self,
        code: &crate::bytecode::FnCode,
        insn: &crate::bytecode::Insn,
        regs: &mut RegSlice,
        type_call_cache: &mut *const (),
        jump_off: &mut i32,
    ) -> Result<()> {
        let (arg_reg, type_name_idx, target_name_idx) = match *insn {
            crate::bytecode::Insn::TypeIsGlobal {
                arg,
                type_name_idx,
                target_name_idx,
                ..
            }
            | crate::bytecode::Insn::TypeIsGlobalJump {
                arg,
                type_name_idx,
                target_name_idx,
                ..
            } => (arg, type_name_idx, target_name_idx),
            _ => unreachable!("exec_type_is_global_insn called for non-TypeIsGlobal insn"),
        };
        let matched = match self.try_exec_type_is_global_fast(
            code,
            &regs[arg_reg as usize],
            type_name_idx,
            target_name_idx,
            type_call_cache,
        ) {
            Some(m) => m,
            None => self.exec_type_is_global_slow(
                code,
                regs,
                arg_reg,
                type_name_idx,
                target_name_idx,
                code.num_locals,
            )?,
        };
        match *insn {
            crate::bytecode::Insn::TypeIsGlobal { dst, is_not, .. } => {
                regs[dst as usize] = Value::bool_(matched ^ is_not);
            }
            crate::bytecode::Insn::TypeIsGlobalJump {
                jump_if_match,
                offset,
                ..
            } => {
                if matched == jump_if_match {
                    *jump_off = offset;
                }
            }
            _ => unreachable!(),
        }
        Ok(())
    }

    /// Zero-spill out-of-line dispatcher for non-jumping fused global builtin
    /// opcodes (`CallGlobalUnary` and `IsInstanceGlobal`, #4163, #4200),
    /// delegating each to its own lean `#[inline(never)]` body so neither
    /// spills the other's registers.
    #[inline(never)]
    fn exec_fused_global_builtin_insn(
        &mut self,
        code: &crate::bytecode::FnCode,
        insn: &crate::bytecode::Insn,
        regs: &mut RegSlice,
        type_call_cache: &mut *const (),
    ) -> Result<()> {
        match *insn {
            crate::bytecode::Insn::CallGlobalUnary { .. } => {
                self.exec_call_global_unary_insn(code, insn, regs, type_call_cache)
            }
            crate::bytecode::Insn::IsInstanceGlobal { .. } => {
                self.exec_isinstance_global_insn(code, insn, regs)
            }
            crate::bytecode::Insn::IsSubclassGlobal { .. } => {
                self.exec_issubclass_global_insn(code, insn, regs)
            }
            _ => unreachable!("exec_fused_global_builtin_insn called for non-fused insn"),
        }
    }

    #[inline(never)]
    fn exec_call_global_unary_insn(
        &mut self,
        code: &crate::bytecode::FnCode,
        insn: &crate::bytecode::Insn,
        regs: &mut RegSlice,
        type_call_cache: &mut *const (),
    ) -> Result<()> {
        let crate::bytecode::Insn::CallGlobalUnary {
            dst,
            arg,
            name_idx,
            expected_tag,
        } = *insn
        else {
            unreachable!("exec_call_global_unary_insn called for non-CallGlobalUnary insn");
        };
        let result = match self.try_exec_call_global_unary_fast(
            code,
            &regs[arg as usize],
            name_idx,
            expected_tag,
            type_call_cache,
        ) {
            Some(value) => value,
            None => self.exec_call_global_unary_slow(code, regs, arg, name_idx, code.num_locals)?,
        };
        regs[dst as usize] = result;
        Ok(())
    }

    #[inline(never)]
    fn exec_isinstance_global_insn(
        &mut self,
        code: &crate::bytecode::FnCode,
        insn: &crate::bytecode::Insn,
        regs: &mut RegSlice,
    ) -> Result<()> {
        let crate::bytecode::Insn::IsInstanceGlobal {
            dst,
            arg,
            fn_name_idx,
            t0_idx,
            t1_idx,
        } = *insn
        else {
            unreachable!("exec_isinstance_global_insn called for non-IsInstanceGlobal insn");
        };
        let result = match self.try_exec_isinstance_global_fast(
            code,
            &regs[arg as usize],
            fn_name_idx,
            t0_idx,
            t1_idx,
        ) {
            Some(matched) => Value::bool_(matched),
            None => self.exec_isinstance_global_slow(
                code,
                regs,
                arg,
                fn_name_idx,
                t0_idx,
                t1_idx,
                code.num_locals,
            )?,
        };
        regs[dst as usize] = result;
        Ok(())
    }

    #[inline(always)]
    fn try_exec_type_is_global_fast(
        &self,
        code: &crate::bytecode::FnCode,
        arg: &Value,
        type_name_idx: u16,
        target_name_idx: u16,
        type_call_cache: &mut *const (),
    ) -> Option<bool> {
        if self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS != 0 || arg.is_unset() {
            return None;
        }
        let cache = Self::direct_type_call_cache(type_call_cache);
        let target_ptr = {
            let env = self.env.borrow();
            let snapshot = env.namespace_cache_snapshot();
            if snapshot.4 {
                return None;
            }
            let global_cache = code.global_cache.borrow();
            let type_ptr = global_cache
                .get(type_name_idx as usize)?
                .lookup_py_class_ptr(
                    snapshot.0,
                    snapshot.1,
                    snapshot.2,
                    snapshot.3,
                    |mirror_epoch, local_index, register| {
                        env.namespace_fastlocal_cached_value(mirror_epoch, local_index, register)
                    },
                    |index, key| env.namespace_root_slot_value(index, key),
                )?;
            if type_ptr != cache.type_class_ptr {
                return None;
            }
            global_cache
                .get(target_name_idx as usize)?
                .lookup_py_class_ptr(
                    snapshot.0,
                    snapshot.1,
                    snapshot.2,
                    snapshot.3,
                    |mirror_epoch, local_index, register| {
                        env.namespace_fastlocal_cached_value(mirror_epoch, local_index, register)
                    },
                    |index, key| env.namespace_root_slot_value(index, key),
                )?
        };
        Some(cache.is_exact_type(arg, target_ptr))
    }

    /// Cold fallback for `TypeIsGlobal` / `TypeIsGlobalJump` (#4154), preserving
    /// exact CPython evaluation order: evaluate `type`, evaluate `arg`, call
    /// `type(arg)`, evaluate target `T`, then compare identity (`is`).
    #[cold]
    #[inline(never)]
    fn exec_type_is_global_slow(
        &mut self,
        code: &crate::bytecode::FnCode,
        regs: &RegSlice,
        arg_reg: crate::bytecode::Reg,
        type_name_idx: u16,
        target_name_idx: u16,
        num_locals: u32,
    ) -> Result<bool> {
        let type_fn = self.load_global_cached(code, type_name_idx)?;
        let arg_val = vm_read(regs, arg_reg, num_locals)?;
        let call_args = [ExpandedCallArg {
            name: None,
            value: arg_val,
        }];
        let actual_type = self.call_function_expanded(type_fn, &call_args)?;
        let target_val = self.load_global_cached(code, target_name_idx)?;
        Ok(actual_type.is_identical_to(&target_val))
    }

    #[inline(always)]
    fn try_exec_call_global_unary_fast(
        &self,
        code: &crate::bytecode::FnCode,
        arg: &Value,
        name_idx: u16,
        expected_tag: u8,
        type_call_cache: &mut *const (),
    ) -> Option<Value> {
        use crate::bytecode::Insn;

        if self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS != 0 || arg.is_unset() {
            return None;
        }
        if expected_tag == Insn::UNARY_BUILTIN_STR
            || expected_tag == Insn::UNARY_BUILTIN_BOOL
            || expected_tag == Insn::UNARY_BUILTIN_SET
            || expected_tag == Insn::UNARY_BUILTIN_TYPE
            || expected_tag == Insn::UNARY_BUILTIN_RANGE
        {
            let cache = Self::direct_type_call_cache(type_call_cache);
            let expected_ptr = match expected_tag {
                Insn::UNARY_BUILTIN_STR => cache.str_class_ptr,
                Insn::UNARY_BUILTIN_BOOL => cache.bool_class_ptr,
                Insn::UNARY_BUILTIN_TYPE => cache.type_class_ptr,
                Insn::UNARY_BUILTIN_RANGE => cache.range_class_ptr,
                _ => cache.set_class_ptr,
            };
            let actual_ptr = {
                let env = self.env.borrow();
                let snapshot = env.namespace_cache_snapshot();
                if snapshot.4 {
                    return None;
                }
                code.global_cache
                    .borrow()
                    .get(name_idx as usize)?
                    .lookup_py_class_ptr(
                        snapshot.0,
                        snapshot.1,
                        snapshot.2,
                        snapshot.3,
                        |mirror_epoch, local_index, register| {
                            env.namespace_fastlocal_cached_value(
                                mirror_epoch,
                                local_index,
                                register,
                            )
                        },
                        |index, key| env.namespace_root_slot_value(index, key),
                    )?
            };
            if actual_ptr != expected_ptr {
                return None;
            }
            return match expected_tag {
                Insn::UNARY_BUILTIN_STR => cache.resolve_str_unary(arg),
                Insn::UNARY_BUILTIN_BOOL => Self::try_direct_builtin_bool(arg),
                Insn::UNARY_BUILTIN_TYPE => cache.resolve_unary(arg),
                Insn::UNARY_BUILTIN_RANGE => Self::try_direct_builtin_range(arg),
                _ => Self::try_direct_builtin_set(arg),
            };
        }
        let builtin_name = {
            let env = self.env.borrow();
            let snapshot = env.namespace_cache_snapshot();
            if snapshot.4 {
                return None;
            }
            code.global_cache
                .borrow()
                .get(name_idx as usize)?
                .lookup_builtin_name(
                    snapshot.0,
                    snapshot.1,
                    snapshot.2,
                    snapshot.3,
                    |mirror_epoch, local_index, register| {
                        env.namespace_fastlocal_cached_value(mirror_epoch, local_index, register)
                    },
                    |index, key| env.namespace_root_slot_value(index, key),
                )?
        };
        self.try_direct_tagged_unary_builtin_call(expected_tag, builtin_name, arg)
    }

    /// Single-hop out-of-line dispatcher for fused `CallSuperMethod` (#4246).
    ///
    /// Keeps `run_bytecode_inner_impl` stack frame unchanged (+0 B) while
    /// performing 1 `env.borrow()`, zero-clone `super` class pointer check,
    /// direct `SuperMethodCacheEntry::tramp_func` upgrade, and direct
    /// `vm_tramp_try_method_owned` entry in one flat call frame.
    #[inline(never)]
    fn vm_exec_fused_super_call(
        &mut self,
        desc: crate::bytecode::CallSuperMethodDesc,
        st: &mut UnwindState,
    ) -> Result<TrampEnter<()>> {
        let super_name_idx = desc
            .fused_super_name_idx
            .expect("vm_exec_fused_super_call requires fused_super_name_idx");
        let call_site_pc = *st.pc - 1;
        let caller_code_ptr = *st.code_ptr;
        // SAFETY: `caller_code_ptr` borrows the caller's live immutable
        // `FnCode` (root `code` or active frame owner on `self.tramp_stack`).
        let caller_code = unsafe { &*caller_code_ptr };
        if let Some((function, receiver)) =
            self.try_resolve_fused_super_tramp(super_name_idx, caller_code, call_site_pc)
            && vm_tramp_arity_may_fit(function.trampoline_arity.get(), (desc.nargs as usize) + 1)
        {
            match self.vm_tramp_try_method_owned(
                desc.dst,
                function,
                receiver,
                desc.args_base,
                desc.nargs,
                st,
            )? {
                TrampEnter::Entered => return Ok(TrampEnter::Entered),
                TrampEnter::VmErr(e) => return Ok(TrampEnter::VmErr(e)),
                TrampEnter::UnwindErr(e) => return Ok(TrampEnter::UnwindErr(e)),
                TrampEnter::Fallback(()) => {}
            }
        }
        match self.exec_fused_super_call_slow(
            desc,
            super_name_idx,
            st.regs,
            *st.num_locals,
            caller_code,
            call_site_pc,
        ) {
            Ok(result) => {
                st.regs[desc.dst as usize] = result;
                Ok(TrampEnter::Fallback(()))
            }
            Err(err) => Ok(TrampEnter::VmErr(err)),
        }
    }

    /// Cold fallback for `CallGlobalUnary` (#4163), preserving exact CPython
    /// left-to-right evaluation order: `LoadGlobal(name_idx)`, `vm_read(arg)`,
    /// then `Call`.
    #[cold]
    #[inline(never)]
    fn exec_call_global_unary_slow(
        &mut self,
        code: &crate::bytecode::FnCode,
        regs: &RegSlice,
        arg_reg: crate::bytecode::Reg,
        name_idx: u16,
        num_locals: u32,
    ) -> Result<Value> {
        let callee = self.load_global_cached(code, name_idx)?;
        let arg_val = vm_read(regs, arg_reg, num_locals)?;
        let call_args = [ExpandedCallArg {
            name: None,
            value: arg_val,
        }];
        self.call_function_expanded(callee, &call_args)
    }

    #[inline(always)]
    fn try_exec_isinstance_global_fast(
        &self,
        code: &crate::bytecode::FnCode,
        arg: &Value,
        fn_name_idx: u16,
        t0_idx: u16,
        t1_idx: u16,
    ) -> Option<bool> {
        if self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS != 0 || arg.is_unset() {
            return None;
        }
        let env = self.env.borrow();
        let snapshot = env.namespace_cache_snapshot();
        if snapshot.4 {
            return None;
        }
        let global_cache = code.global_cache.borrow();
        let builtin_name = global_cache
            .get(fn_name_idx as usize)?
            .lookup_builtin_name(
                snapshot.0,
                snapshot.1,
                snapshot.2,
                snapshot.3,
                |mirror_epoch, local_index, register| {
                    env.namespace_fastlocal_cached_value(mirror_epoch, local_index, register)
                },
                |index, key| env.namespace_root_slot_value(index, key),
            )?;
        if !Self::is_canonical_isinstance_builtin(builtin_name) {
            return None;
        }
        let t0_entry = global_cache.get(t0_idx as usize)?;
        if t1_idx == u16::MAX {
            return t0_entry.with_py_class(
                snapshot.0,
                snapshot.1,
                snapshot.2,
                snapshot.3,
                |mirror_epoch, local_index, register| {
                    env.namespace_fastlocal_cached_value(mirror_epoch, local_index, register)
                },
                |index, key| env.namespace_root_slot_value(index, key),
                |t0| crate::interpreter::isinstance_fast_class(arg, t0),
            );
        }
        let t1_entry = global_cache.get(t1_idx as usize)?;
        t0_entry.with_py_class(
            snapshot.0,
            snapshot.1,
            snapshot.2,
            snapshot.3,
            |mirror_epoch, local_index, register| {
                env.namespace_fastlocal_cached_value(mirror_epoch, local_index, register)
            },
            |index, key| env.namespace_root_slot_value(index, key),
            |t0| {
                t1_entry.with_py_class(
                    snapshot.0,
                    snapshot.1,
                    snapshot.2,
                    snapshot.3,
                    |mirror_epoch, local_index, register| {
                        env.namespace_fastlocal_cached_value(mirror_epoch, local_index, register)
                    },
                    |index, key| env.namespace_root_slot_value(index, key),
                    |t1| crate::interpreter::isinstance_fast_pair(arg, t0, t1),
                )
            },
        )
    }

    /// Cold fallback for `IsInstanceGlobal` (#4163), preserving exact CPython
    /// left-to-right evaluation order: `isinstance`, `arg`, `T0`, optional `T1`
    /// (packed into `(T0, T1)`), then `Call`.
    #[cold]
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn exec_isinstance_global_slow(
        &mut self,
        code: &crate::bytecode::FnCode,
        regs: &RegSlice,
        arg_reg: crate::bytecode::Reg,
        fn_name_idx: u16,
        t0_idx: u16,
        t1_idx: u16,
        num_locals: u32,
    ) -> Result<Value> {
        let fn_val = self.load_global_cached(code, fn_name_idx)?;
        let arg_val = vm_read(regs, arg_reg, num_locals)?;
        let t0_val = self.load_global_cached(code, t0_idx)?;
        let classinfo = if t1_idx == u16::MAX {
            t0_val
        } else {
            let t1_val = self.load_global_cached(code, t1_idx)?;
            Value::tuple(vec![t0_val, t1_val])
        };
        let call_args = [
            ExpandedCallArg {
                name: None,
                value: arg_val,
            },
            ExpandedCallArg {
                name: None,
                value: classinfo,
            },
        ];
        self.call_function_expanded(fn_val, &call_args)
    }

    #[inline(never)]
    fn exec_issubclass_global_insn(
        &mut self,
        code: &crate::bytecode::FnCode,
        insn: &crate::bytecode::Insn,
        regs: &mut RegSlice,
    ) -> Result<()> {
        let crate::bytecode::Insn::IsSubclassGlobal {
            dst,
            fn_name_idx,
            cls_idx,
            base_idx,
        } = *insn
        else {
            unreachable!("exec_issubclass_global_insn called for non-IsSubclassGlobal insn");
        };
        let result =
            match self.try_exec_issubclass_global_fast(code, fn_name_idx, cls_idx, base_idx) {
                Some(matched) => Value::bool_(matched),
                None => self.exec_issubclass_global_slow(code, fn_name_idx, cls_idx, base_idx)?,
            };
        regs[dst as usize] = result;
        Ok(())
    }

    #[inline(always)]
    fn try_exec_issubclass_global_fast(
        &self,
        code: &crate::bytecode::FnCode,
        fn_name_idx: u16,
        cls_idx: u16,
        base_idx: u16,
    ) -> Option<bool> {
        if self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS != 0 {
            return None;
        }
        let env = self.env.borrow();
        let snapshot = env.namespace_cache_snapshot();
        if snapshot.4 {
            return None;
        }
        let global_cache = code.global_cache.borrow();
        let builtin_name = global_cache
            .get(fn_name_idx as usize)?
            .lookup_builtin_name(
                snapshot.0,
                snapshot.1,
                snapshot.2,
                snapshot.3,
                |mirror_epoch, local_index, register| {
                    env.namespace_fastlocal_cached_value(mirror_epoch, local_index, register)
                },
                |index, key| env.namespace_root_slot_value(index, key),
            )?;
        if !Self::is_canonical_issubclass_builtin(builtin_name) {
            return None;
        }
        let cls_entry = global_cache.get(cls_idx as usize)?;
        let base_entry = global_cache.get(base_idx as usize)?;
        cls_entry.with_py_class(
            snapshot.0,
            snapshot.1,
            snapshot.2,
            snapshot.3,
            |mirror_epoch, local_index, register| {
                env.namespace_fastlocal_cached_value(mirror_epoch, local_index, register)
            },
            |index, key| env.namespace_root_slot_value(index, key),
            |cls_rc| {
                base_entry.with_py_class(
                    snapshot.0,
                    snapshot.1,
                    snapshot.2,
                    snapshot.3,
                    |mirror_epoch, local_index, register| {
                        env.namespace_fastlocal_cached_value(mirror_epoch, local_index, register)
                    },
                    |index, key| env.namespace_root_slot_value(index, key),
                    |base_rc| Self::try_issubclass_fast_classes(cls_rc, base_rc),
                )
            },
        )
    }

    /// Cold fallback for `IsSubclassGlobal` (#4221), preserving exact CPython
    /// left-to-right evaluation order (`issubclass`, `cls`, `base`, then `Call`).
    #[cold]
    #[inline(never)]
    fn exec_issubclass_global_slow(
        &mut self,
        code: &crate::bytecode::FnCode,
        fn_name_idx: u16,
        cls_idx: u16,
        base_idx: u16,
    ) -> Result<Value> {
        let fn_val = self.load_global_cached(code, fn_name_idx)?;
        let cls_val = self.load_global_cached(code, cls_idx)?;
        let base_val = self.load_global_cached(code, base_idx)?;
        let call_args = [
            ExpandedCallArg {
                name: None,
                value: cls_val,
            },
            ExpandedCallArg {
                name: None,
                value: base_val,
            },
        ];
        self.call_function_expanded(fn_val, &call_args)
    }

    /// Enter a planned Python `__init__` trampoline directly from `st.regs[func_reg]`
    /// without cloning the callee `Value` (`OpaqueSlot` rc++/rc-- eliminated, #4221).
    #[inline(never)]
    fn vm_tramp_try_plain_class_init_from_reg(
        &mut self,
        func_reg: u32,
        argc: u8,
        plan: &crate::interpreter::PlainClassPlan,
        st: &mut UnwindState,
    ) -> Result<TrampEnter<()>> {
        let class = match st.regs[func_reg as usize]
            .as_some()
            .and_then(Value::as_opaque)
        {
            Some(pyrust_core::Opaque::PyClass(class)) => Rc::clone(class),
            _ => return Ok(TrampEnter::Fallback(())),
        };
        self.vm_tramp_try_plain_class_init(func_reg, argc, &class, plan, st)
    }

    /// Direct 1-hop trampoline entry for fused [`crate::bytecode::Insn::CallReg`]
    /// targeting a plain `UserFunction` (`trampoline_arity < TRAMPOLINE_PLAIN_LIMIT`)
    /// when `VM_HOOK_FRAME_EVENTS` is clear (#4241).
    ///
    /// `ops` packs `(dst: u16, arg0: u16, arg1: u16, argc: u8)` into a single
    /// register-sized word so `run_bytecode_inner_impl` avoids spilling call-reg
    /// operands onto the VM stack frame. On gate rejection (active exception
    /// handlers, arity mismatch, `code_rebound`, or trampoline arena full),
    /// delegates directly to [`Self::vm_exec_call_reg_slow`].
    #[inline(never)]
    fn vm_tramp_try_call_reg_user_fn(
        &mut self,
        ops: u64,
        func_reg: u32,
        func: Rc<pyrust_core::UserFunction>,
        st: &mut UnwindState,
    ) -> Result<TrampEnter<()>> {
        debug_assert_eq!(self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS, 0);
        let dst = (ops & 0xFFFF) as u32;
        let arg0 = ((ops >> 16) & 0xFFFF) as u32;
        let arg1 = ((ops >> 32) & 0xFFFF) as u32;
        let argc = ((ops >> 48) & 0xFF) as u8;
        let Some((callee_code, base)) = vm_tramp_check_gate(
            &func,
            st.exc_handlers,
            argc as usize,
            0,
            &mut self.tramp_arena,
        ) else {
            drop(func);
            let caller_code_ptr = *st.code_ptr;
            // SAFETY: `caller_code_ptr` borrows the caller's live immutable
            // `FnCode` (root `code` or active frame owner on `self.tramp_stack`),
            // which remains live across `vm_exec_call_reg_slow`.
            let caller_code = unsafe { &*caller_code_ptr };
            return self.vm_exec_call_reg_slow(caller_code, dst, func_reg, arg0, arg1, argc, st);
        };
        let num_regs = callee_code.num_regs as usize;
        let callee_num_locals = callee_code.num_locals;
        let callee_num_iters = callee_code.num_iters;
        let callee_is_class_method = callee_code.is_class_method;
        let callee_code_ptr: *const crate::bytecode::FnCode = callee_code;
        let regs_slice: &[Value] = st.regs;
        if argc >= 1 {
            if regs_slice[arg0 as usize].is_unset() {
                let Err(err) = vm_read(st.regs, arg0, *st.num_locals) else {
                    unreachable!();
                };
                return Ok(TrampEnter::VmErr(err));
            }
            if argc >= 2 && regs_slice[arg1 as usize].is_unset() {
                let Err(err) = vm_read(st.regs, arg1, *st.num_locals) else {
                    unreachable!();
                };
                return Ok(TrampEnter::VmErr(err));
            }
        }
        // SAFETY: `st.call_depth_cell` was obtained from `call_depth_cell()` on
        // the current OS thread at `run_bytecode_inner_impl` entry.
        let Some(depth_guard) =
            (unsafe { CallDepthGuard::try_enter_with(st.call_depth_cell, max_call_depth(self)) })
        else {
            return Ok(TrampEnter::UnwindErr(self.recursion_limit_error()?));
        };
        let nparams = argc as usize;
        let arity = func.trampoline_arity.get() as usize;
        debug_assert_eq!(self.tramp_arena.len(), base);
        // SAFETY: `vm_tramp_check_gate` verified `base + num_regs <= capacity`,
        // `arity <= num_regs`, and `param_binds[0..arity] == Reg(0..arity)`;
        // `arg0` (and `arg1` when `argc >= 2`) were bounds-checked above.
        unsafe {
            let dst_ptr = self.tramp_arena.as_mut_ptr().add(base);
            if argc >= 1 {
                dst_ptr.write(regs_slice.get_unchecked(arg0 as usize).clone());
                if argc >= 2 {
                    dst_ptr
                        .add(1)
                        .write(regs_slice.get_unchecked(arg1 as usize).clone());
                }
            }
            if nparams < arity {
                vm_tramp_write_omitted_defaults_uninit(dst_ptr, &func, nparams, arity);
            }
            for i in arity..num_regs {
                dst_ptr.add(i).write(Value::unset());
            }
            self.tramp_arena.set_len(base + num_regs);
        }
        if let Some(slot) = func.self_bind {
            self.tramp_arena[base + slot as usize] = Value::user_function(Rc::clone(&func));
        }
        self.vm_tramp_commit_frame(
            dst,
            base,
            num_regs,
            callee_code_ptr,
            callee_num_locals,
            callee_num_iters,
            callee_is_class_method,
            func,
            depth_guard,
            None,
            st,
        );
        Ok(TrampEnter::Entered)
    }

    /// Cold error-unwinding path shared by all `tramp_finish!` sites in
    /// `run_bytecode_inner_impl` (#4241).
    ///
    /// `mode`: `0` = `Err(e)` (`tramp_unwind_err!`), `1` = `Ok(UnwindErr(e))`
    /// (checks static exc table, else `tramp_unwind_err!`), `2` = `Ok(VmErr(e))`
    /// (`vm_try!`).
    #[cold]
    #[inline(never)]
    fn vm_tramp_finish_error(
        &mut self,
        err: PyError,
        mode: u8,
        frame_base_env: &EnvRef,
        st: &mut UnwindState,
    ) -> UnwindOutcome {
        let code_ptr = *st.code_ptr;
        // SAFETY: `code_ptr` points to the active frame's live immutable
        // `FnCode` (root `code` or active frame owner on `self.tramp_stack`).
        let code = unsafe { &*code_ptr };
        if mode == 2 || (mode == 1 && vm_exc_table_covers(code, st.pc.wrapping_sub(1))) {
            self.vm_handle_or_unwind_error(err, code, frame_base_env, st)
        } else {
            let outcome = self.vm_unwind_error(err, st);
            if matches!(outcome, UnwindOutcome::Resume(_)) {
                self.vm_resume_frame_base_env(frame_base_env);
            }
            outcome
        }
    }

    /// Out-of-line dispatcher for fused [`crate::bytecode::Insn::CallReg`]
    /// (`argc <= 2`, #4221): executes local-bound calls directly from arbitrary
    /// `(func, arg0, arg1)` registers into `dst` with zero intermediate `Move`s,
    /// preserving exact left-to-right `UnboundLocalError` checks, aliasing
    /// (`dst == func | arg0 | arg1`), call-site caching, and hook parity.
    #[inline(never)]
    fn vm_exec_call_reg(
        &mut self,
        ops: u64,
        func_reg: u32,
        type_call_cache: &mut *const (),
        st: &mut UnwindState,
    ) -> Result<TrampEnter<()>> {
        let dst = (ops & 0xFFFF) as u32;
        let arg0 = ((ops >> 16) & 0xFFFF) as u32;
        let arg1 = ((ops >> 32) & 0xFFFF) as u32;
        let argc = ((ops >> 48) & 0xFF) as u8;
        let caller_code_ptr = *st.code_ptr;
        // SAFETY: `caller_code_ptr` borrows the caller's live immutable `FnCode`
        // (root `code` or active frame owner on `self.tramp_stack`).
        let code = unsafe { &*caller_code_ptr };
        if st.regs[func_reg as usize].is_unset() {
            let Err(err) = vm_read(st.regs, func_reg, *st.num_locals) else {
                unreachable!();
            };
            return Ok(TrampEnter::VmErr(err));
        }
        enum CallRegFastCallee {
            User(Rc<pyrust_core::UserFunction>),
            Builtin(&'static str),
            PyClass(usize),
            BuiltinObject(*const std::cell::RefCell<Box<dyn std::any::Any>>),
            Other,
        }
        let callee = match st.regs[func_reg as usize].kind() {
            ValueKind::UserFunction(f) => CallRegFastCallee::User(Rc::clone(f)),
            ValueKind::BuiltinFunction(name) => CallRegFastCallee::Builtin(name),
            ValueKind::PyClass(class) if self.vm_hooks_flags & VM_HOOK_PROFILE == 0 => {
                CallRegFastCallee::PyClass(Rc::as_ptr(class) as usize)
            }
            ValueKind::BuiltinObject { state, .. }
                if self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS == 0 =>
            {
                CallRegFastCallee::BuiltinObject(Rc::as_ptr(state))
            }
            _ => CallRegFastCallee::Other,
        };
        match callee {
            CallRegFastCallee::User(f) => {
                let raw_arity = f.trampoline_arity.get();
                if raw_arity < pyrust_core::UserFunction::TRAMPOLINE_PLAIN_LIMIT {
                    // Plain `UserFunction` with `VM_HOOK_FRAME_EVENTS == 0`
                    // already took the 1-hop `vm_tramp_try_call_reg_user_fn`
                    // path in `Insn::CallReg`; reaching here means frame-event
                    // hooks are active, so fall through to the slow path.
                } else if raw_arity != pyrust_core::UserFunction::TRAMPOLINE_INELIGIBLE
                    && raw_arity
                        & (pyrust_core::UserFunction::TRAMPOLINE_VARARGS_FLAG
                            | pyrust_core::UserFunction::TRAMPOLINE_VARKW_FLAG)
                        != 0
                {
                    match self.vm_tramp_enter_varargs_fast_reg(
                        dst, f, None, arg0, arg1, argc, raw_arity, st,
                    )? {
                        TrampEnter::Fallback(_) => {}
                        TrampEnter::Entered => return Ok(TrampEnter::Entered),
                        TrampEnter::VmErr(e) => return Ok(TrampEnter::VmErr(e)),
                        TrampEnter::UnwindErr(e) => return Ok(TrampEnter::UnwindErr(e)),
                    }
                } else if Self::has_variadic_param(&f) {
                    match self.vm_exec_call_reg_variadic(dst, f, None, arg0, arg1, argc, st)? {
                        TrampEnter::Fallback(()) => {}
                        other => return Ok(other),
                    }
                }
            }
            CallRegFastCallee::Builtin(builtin_name) => {
                if self.vm_hooks_flags & VM_HOOK_PROFILE == 0 {
                    if argc == 1
                        && let Some(result) = self
                            .try_direct_unary_builtin_call(builtin_name, &st.regs[arg0 as usize])
                    {
                        st.regs[dst as usize] = result;
                        return Ok(TrampEnter::Fallback(()));
                    }
                    if argc == 2
                        && let Some(result) = Self::try_direct_binary_builtin_call(
                            builtin_name,
                            &st.regs[arg0 as usize],
                            &st.regs[arg1 as usize],
                        )
                    {
                        st.regs[dst as usize] = result;
                        return Ok(TrampEnter::Fallback(()));
                    }
                    match self.try_exec_builtin_fn_vector_call_reg(
                        st.regs,
                        arg0,
                        arg1,
                        argc,
                        builtin_name,
                        code,
                        *st.pc - 1,
                    ) {
                        Ok(Some(value)) => {
                            st.regs[dst as usize] = value;
                            return Ok(TrampEnter::Fallback(()));
                        }
                        Ok(None) => {}
                        Err(err) => return Ok(TrampEnter::VmErr(err)),
                    }
                }
                if builtin_name == "next"
                    && (argc == 1 || argc == 2)
                    && is_plain_generator_value(&st.regs[arg0 as usize])
                {
                    match self.vm_exec_call_reg_next(dst, arg0, arg1, argc, st) {
                        Ok(NextCallOutcome::Driving) => return Ok(TrampEnter::Entered),
                        Ok(NextCallOutcome::Done(value)) => {
                            st.regs[dst as usize] = value;
                            return Ok(TrampEnter::Fallback(()));
                        }
                        Ok(NextCallOutcome::Generic) => {}
                        Err(err) => return Ok(TrampEnter::VmErr(err)),
                    }
                }
            }
            CallRegFastCallee::PyClass(class_ptr) => {
                if argc == 1
                    && let Some(result) = Self::try_direct_unary_type_call_cached(
                        type_call_cache,
                        class_ptr,
                        &st.regs[arg0 as usize],
                    )
                {
                    st.regs[dst as usize] = result;
                    return Ok(TrampEnter::Fallback(()));
                }
                let mut out_plan = None;
                match self.try_exec_py_class_call_reg(
                    st.regs,
                    ops,
                    func_reg,
                    *st.num_locals,
                    code,
                    *st.pc - 1,
                    &mut out_plan,
                ) {
                    Ok(super::fast_path::PyClassRegStatus::Done) => {
                        return Ok(TrampEnter::Fallback(()));
                    }
                    Ok(super::fast_path::PyClassRegStatus::PythonInit) => {
                        let plan = out_plan.as_ref().expect("PythonInit sets out_plan");
                        match self.vm_exec_call_reg_plain_class_init(
                            dst, func_reg, arg0, arg1, argc, plan, st,
                        )? {
                            TrampEnter::Fallback(()) => {}
                            other => return Ok(other),
                        }
                    }
                    Ok(super::fast_path::PyClassRegStatus::Miss) => {}
                    Err(err) => return Ok(TrampEnter::VmErr(err)),
                }
            }
            CallRegFastCallee::BuiltinObject(state_ptr) => {
                if (ops >> 56) != 0 {
                    match self.vm_try_enter_bound_send_drive(dst, arg0, state_ptr, st) {
                        Ok(true) => return Ok(TrampEnter::Entered),
                        Ok(false) => {}
                        Err(err) => return Ok(TrampEnter::VmErr(err)),
                    }
                }
            }
            CallRegFastCallee::Other => {}
        }
        self.vm_exec_call_reg_slow(code, dst, func_reg, arg0, arg1, argc, st)
    }

    /// Direct 1-hop trampoline entry for fused [`crate::bytecode::Insn::CallReg`]
    /// targeting a `BoundMethod` when `VM_HOOK_FRAME_EVENTS == 0` (#4379).
    #[inline(never)]
    fn vm_tramp_try_call_reg_bound_method(
        &mut self,
        ops: u64,
        func_reg: u32,
        st: &mut UnwindState,
    ) -> Result<TrampEnter<()>> {
        debug_assert_eq!(self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS, 0);
        let dst = (ops & 0xFFFF) as u32;
        let arg0 = ((ops >> 16) & 0xFFFF) as u32;
        let arg1 = ((ops >> 32) & 0xFFFF) as u32;
        let argc = ((ops >> 48) & 0xFF) as u8;
        let Some(pyrust_core::Opaque::BoundMethod {
            function, receiver, ..
        }) = st.regs[func_reg as usize]
            .as_some()
            .and_then(Value::as_opaque)
        else {
            let caller_code_ptr = *st.code_ptr;
            // SAFETY: `caller_code_ptr` borrows the caller's live immutable `FnCode`.
            let caller_code = unsafe { &*caller_code_ptr };
            return self.vm_exec_call_reg_slow(caller_code, dst, func_reg, arg0, arg1, argc, st);
        };
        let nsupplied = (argc as usize) + 1;
        if function.self_bind.is_none()
            && let Some((callee_code, base)) = vm_tramp_check_gate(
                function,
                st.exc_handlers,
                nsupplied,
                0,
                &mut self.tramp_arena,
            )
        {
            let num_regs = callee_code.num_regs as usize;
            let callee_num_locals = callee_code.num_locals;
            let callee_num_iters = callee_code.num_iters;
            let callee_is_class_method = callee_code.is_class_method;
            let callee_code_ptr: *const crate::bytecode::FnCode = callee_code;
            let arity = function.trampoline_arity.get() as usize;
            if argc >= 1 {
                if st.regs[arg0 as usize].is_unset() {
                    let Err(err) = vm_read(st.regs, arg0, *st.num_locals) else {
                        unreachable!();
                    };
                    return Ok(TrampEnter::VmErr(err));
                }
                if argc >= 2 && st.regs[arg1 as usize].is_unset() {
                    let Err(err) = vm_read(st.regs, arg1, *st.num_locals) else {
                        unreachable!();
                    };
                    return Ok(TrampEnter::VmErr(err));
                }
            }
            // SAFETY: `st.call_depth_cell` comes from `call_depth_cell()` on this thread.
            let Some(depth_guard) = (unsafe {
                CallDepthGuard::try_enter_with(st.call_depth_cell, max_call_depth(self))
            }) else {
                return Ok(TrampEnter::UnwindErr(self.recursion_limit_error()?));
            };
            debug_assert_eq!(self.tramp_arena.len(), base);
            // SAFETY: `vm_tramp_check_gate` verified `base + num_regs <= capacity`,
            // `arity <= num_regs`, and `arg0`/`arg1` were checked initialized above.
            unsafe {
                let dst_ptr = self.tramp_arena.as_mut_ptr().add(base);
                dst_ptr.write(receiver.clone());
                if argc >= 1 {
                    dst_ptr.add(1).write(st.regs[arg0 as usize].clone());
                    if argc >= 2 {
                        dst_ptr.add(2).write(st.regs[arg1 as usize].clone());
                    }
                }
                if nsupplied < arity {
                    vm_tramp_write_omitted_defaults_uninit(dst_ptr, function, nsupplied, arity);
                }
                for i in arity..num_regs {
                    dst_ptr.add(i).write(Value::unset());
                }
                self.tramp_arena.set_len(base + num_regs);
            }
            let f = Rc::clone(function);
            self.vm_tramp_commit_frame(
                dst,
                base,
                num_regs,
                callee_code_ptr,
                callee_num_locals,
                callee_num_iters,
                callee_is_class_method,
                f,
                depth_guard,
                None,
                st,
            );
            return Ok(TrampEnter::Entered);
        }
        if Self::has_variadic_param(function) {
            let f = Rc::clone(function);
            let recv = receiver.clone();
            match self.vm_exec_call_reg_variadic(dst, f, Some(recv), arg0, arg1, argc, st)? {
                TrampEnter::Fallback(()) => {}
                other => return Ok(other),
            }
        }
        let caller_code_ptr = *st.code_ptr;
        // SAFETY: `caller_code_ptr` borrows the caller's live immutable `FnCode`.
        let caller_code = unsafe { &*caller_code_ptr };
        self.vm_exec_call_reg_slow(caller_code, dst, func_reg, arg0, arg1, argc, st)
    }

    /// Direct 1-hop dispatcher for fused [`crate::bytecode::Insn::CallReg`]
    /// targeting a `PyClass` when `VM_HOOK_FRAME_EVENTS == 0` (#4379).
    #[inline(never)]
    fn vm_exec_call_reg_py_class(
        &mut self,
        ops: u64,
        func_reg: u32,
        st: &mut UnwindState,
    ) -> Result<TrampEnter<()>> {
        let dst = (ops & 0xFFFF) as u32;
        let arg0 = ((ops >> 16) & 0xFFFF) as u32;
        let arg1 = ((ops >> 32) & 0xFFFF) as u32;
        let argc = ((ops >> 48) & 0xFF) as u8;
        let caller_code_ptr = *st.code_ptr;
        // SAFETY: `caller_code_ptr` borrows the caller's live immutable `FnCode`.
        let caller_code = unsafe { &*caller_code_ptr };
        let mut out_plan = None;
        match self.try_exec_py_class_call_reg(
            st.regs,
            ops,
            func_reg,
            *st.num_locals,
            caller_code,
            *st.pc - 1,
            &mut out_plan,
        ) {
            Ok(super::fast_path::PyClassRegStatus::Done) => {
                return Ok(TrampEnter::Fallback(()));
            }
            Ok(super::fast_path::PyClassRegStatus::PythonInit) => {
                let plan = out_plan.as_ref().expect("PythonInit sets out_plan");
                match self
                    .vm_exec_call_reg_plain_class_init(dst, func_reg, arg0, arg1, argc, plan, st)?
                {
                    TrampEnter::Fallback(()) => {}
                    other => return Ok(other),
                }
            }
            Ok(super::fast_path::PyClassRegStatus::Miss) => {}
            Err(err) => return Ok(TrampEnter::VmErr(err)),
        }
        self.vm_exec_call_reg_slow(caller_code, dst, func_reg, arg0, arg1, argc, st)
    }

    /// Variadic trampoline entry (`*args` / `**kwargs`) for fused `CallReg`
    /// (`argc <= 2`, #4221): delegates contiguous shapes directly to
    /// [`Self::vm_tramp_try_variadic`] and binds non-contiguous 2-arg calls
    /// (`arg1 != arg0 + 1`, e.g., `f(v, v)`) directly on the trampoline.
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn vm_exec_call_reg_variadic(
        &mut self,
        dst: u32,
        f: Rc<pyrust_core::UserFunction>,
        recv: Option<Value>,
        arg0: u32,
        arg1: u32,
        argc: u8,
        st: &mut UnwindState,
    ) -> Result<TrampEnter<()>> {
        let raw_arity = f.trampoline_arity.get();
        if raw_arity != pyrust_core::UserFunction::TRAMPOLINE_INELIGIBLE
            && raw_arity
                & (pyrust_core::UserFunction::TRAMPOLINE_VARARGS_FLAG
                    | pyrust_core::UserFunction::TRAMPOLINE_VARKW_FLAG)
                != 0
        {
            return match self
                .vm_tramp_enter_varargs_fast_reg(dst, f, recv, arg0, arg1, argc, raw_arity, st)?
            {
                TrampEnter::Fallback(_) => Ok(TrampEnter::Fallback(())),
                TrampEnter::Entered => Ok(TrampEnter::Entered),
                TrampEnter::VmErr(e) => Ok(TrampEnter::VmErr(e)),
                TrampEnter::UnwindErr(e) => Ok(TrampEnter::UnwindErr(e)),
            };
        }
        if argc == 0 {
            return self.vm_tramp_try_variadic(dst, &f, recv, 0, 0, st);
        }
        if argc == 1 {
            return self.vm_tramp_try_variadic(dst, &f, recv, arg0, 1, st);
        }
        if arg1 == arg0 + 1 {
            return self.vm_tramp_try_variadic(dst, &f, recv, arg0, 2, st);
        }
        if self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS != 0 || f.defaults_override.borrow().is_some()
        {
            return Ok(TrampEnter::Fallback(()));
        }
        let Some(shape) = Self::variadic_trampoline_shape(&f) else {
            return Ok(TrampEnter::Fallback(()));
        };
        let params = &f.params;
        let nsupplied = 2usize + usize::from(recv.is_some());
        if nsupplied > shape.nfixed && shape.star.is_none() {
            return Ok(TrampEnter::Fallback(()));
        }
        let nbound = nsupplied.min(shape.nfixed);
        let kwonly =
            shape.star.map_or(shape.nfixed, |s| s + 1)..shape.varkw.unwrap_or(params.len());
        if (nbound..shape.nfixed)
            .chain(kwonly.clone())
            .any(|i| !params.has_default_at(i))
        {
            return Ok(TrampEnter::Fallback(()));
        }
        let Some((callee_code, base)) =
            vm_tramp_kw_gate(&f, st.exc_handlers, 0, &mut self.tramp_arena)
        else {
            return Ok(TrampEnter::Fallback(()));
        };
        let num_regs = callee_code.num_regs as usize;
        let callee_num_locals = callee_code.num_locals;
        let callee_num_iters = callee_code.num_iters;
        let callee_is_class_method = callee_code.is_class_method;
        let callee_code_ptr: *const crate::bytecode::FnCode = callee_code;
        let a0 = match vm_read(st.regs, arg0, *st.num_locals) {
            Ok(v) => v,
            Err(e) => return Ok(TrampEnter::VmErr(e)),
        };
        let a1 = match vm_read(st.regs, arg1, *st.num_locals) {
            Ok(v) => v,
            Err(e) => return Ok(TrampEnter::VmErr(e)),
        };
        let Some(depth_guard) =
            (unsafe { CallDepthGuard::try_enter_with(st.call_depth_cell, max_call_depth(self)) })
        else {
            return Ok(TrampEnter::UnwindErr(self.recursion_limit_error()?));
        };
        debug_assert_eq!(self.tramp_arena.len(), base);
        Value::extend_unset(&mut self.tramp_arena, num_regs);
        let mut star_items: smallvec::SmallVec<[Value; 4]> = smallvec::SmallVec::new();
        let mut pi = 0usize;
        if let Some(recv) = recv {
            if shape.nfixed > 0 {
                vm_tramp_bind_param(&mut self.tramp_arena, base, &f, 0, recv);
            } else {
                star_items.push(recv);
            }
            pi = 1;
        }
        for v in [a0, a1] {
            if pi < shape.nfixed {
                vm_tramp_bind_param(&mut self.tramp_arena, base, &f, pi, v);
            } else {
                star_items.push(v);
            }
            pi += 1;
        }
        for omitted in (nbound..shape.nfixed).chain(kwonly) {
            if let Some(default) = params.default_at(omitted) {
                vm_tramp_bind_param(&mut self.tramp_arena, base, &f, omitted, default.clone());
            }
        }
        if let Some(star) = shape.star {
            let tuple = vm_tramp_star_tuple(star_items);
            vm_tramp_bind_param(&mut self.tramp_arena, base, &f, star, tuple);
        }
        if let Some(varkw) = shape.varkw {
            vm_tramp_bind_param(
                &mut self.tramp_arena,
                base,
                &f,
                varkw,
                vm_tramp_empty_kwargs(),
            );
        }
        if let Some(slot) = f.self_bind {
            self.tramp_arena[base + slot as usize] = Value::user_function(Rc::clone(&f));
        }
        self.vm_tramp_commit_frame(
            dst,
            base,
            num_regs,
            callee_code_ptr,
            callee_num_locals,
            callee_num_iters,
            callee_is_class_method,
            f,
            depth_guard,
            None,
            st,
        );
        Ok(TrampEnter::Entered)
    }

    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn vm_exec_call_reg_plain_class_init(
        &mut self,
        dst: u32,
        func_reg: u32,
        arg0: u32,
        arg1: u32,
        argc: u8,
        plan: &crate::interpreter::PlainClassPlan,
        st: &mut UnwindState,
    ) -> Result<TrampEnter<()>> {
        if self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS != 0 {
            return Ok(TrampEnter::Fallback(()));
        }
        let Some(f) = plan.trampoline_init() else {
            return Ok(TrampEnter::Fallback(()));
        };
        let nsupplied = (argc as usize) + 1;
        let Some((callee_code, base)) =
            vm_tramp_check_gate(&f, st.exc_handlers, nsupplied, 1, &mut self.tramp_arena)
        else {
            return Ok(TrampEnter::Fallback(()));
        };
        let num_regs = callee_code.num_regs as usize;
        let callee_num_locals = callee_code.num_locals;
        let callee_num_iters = callee_code.num_iters;
        let callee_is_class_method = callee_code.is_class_method;
        let callee_code_ptr: *const crate::bytecode::FnCode = callee_code;
        if argc >= 1 {
            if st.regs[arg0 as usize].is_unset() {
                let Err(err) = vm_read(st.regs, arg0, *st.num_locals) else {
                    unreachable!();
                };
                return Ok(TrampEnter::VmErr(err));
            }
            if argc >= 2 && st.regs[arg1 as usize].is_unset() {
                let Err(err) = vm_read(st.regs, arg1, *st.num_locals) else {
                    unreachable!();
                };
                return Ok(TrampEnter::VmErr(err));
            }
        }
        let Some(depth_guard) =
            (unsafe { CallDepthGuard::try_enter_with(st.call_depth_cell, max_call_depth(self)) })
        else {
            return Ok(TrampEnter::UnwindErr(self.recursion_limit_error()?));
        };
        let class = match st.regs[func_reg as usize]
            .as_some()
            .and_then(Value::as_opaque)
        {
            Some(pyrust_core::Opaque::PyClass(class)) => Rc::clone(class),
            _ => return Ok(TrampEnter::Fallback(())),
        };
        let instance = self.allocate_plain_instance(&class, plan);
        let arity = f.trampoline_arity.get() as usize;
        debug_assert_eq!(self.tramp_arena.len(), base);
        unsafe {
            let dst_ptr = self.tramp_arena.as_mut_ptr().add(base);
            dst_ptr.write(instance.clone());
            if argc >= 1 {
                dst_ptr.add(1).write(st.regs[arg0 as usize].clone());
                if argc >= 2 {
                    dst_ptr.add(2).write(st.regs[arg1 as usize].clone());
                }
            }
            if nsupplied < arity {
                vm_tramp_write_omitted_defaults_uninit(dst_ptr, &f, nsupplied, arity);
            }
            for i in arity..num_regs {
                dst_ptr.add(i).write(Value::unset());
            }
            dst_ptr.add(num_regs).write(instance);
            self.tramp_arena.set_len(base + num_regs + 1);
        }
        if let Some(slot) = f.self_bind {
            self.tramp_arena[base + slot as usize] = Value::user_function(Rc::clone(&f));
        }
        debug_assert_eq!(dst & TRAMP_DST_CONSTRUCTOR, 0);
        self.vm_tramp_commit_frame(
            dst | TRAMP_DST_CONSTRUCTOR,
            base,
            num_regs,
            callee_code_ptr,
            callee_num_locals,
            callee_num_iters,
            callee_is_class_method,
            f,
            depth_guard,
            None,
            st,
        );
        if let Some(frame) = self.tramp_stack.last_mut()
            && frame.parked_iter_slots == NO_PARKED_ITER_SLOTS
        {
            frame.parked_iter_slots = SPECIAL_RETURN_NO_PARKED_ITER_SLOTS;
        }
        Ok(TrampEnter::Entered)
    }

    /// Canonical `next(g)` / `next(g, default)` through fused `CallReg`
    /// (#3638, #4221): resumes a plain generator on the generator trampoline
    /// without contiguous argument staging.
    #[inline(never)]
    fn vm_exec_call_reg_next(
        &mut self,
        dst: crate::bytecode::Reg,
        arg0: crate::bytecode::Reg,
        arg1: crate::bytecode::Reg,
        argc: u8,
        st: &mut UnwindState,
    ) -> Result<NextCallOutcome> {
        if self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS != 0 {
            return Ok(NextCallOutcome::Generic);
        }
        let state_rc = match st.regs[arg0 as usize].as_some().map(Value::kind) {
            Some(ValueKind::Generator(state))
                if state.kind() == pyrust_core::GeneratorKind::Generator =>
            {
                Rc::clone(state)
            }
            _ => return Ok(NextCallOutcome::Generic),
        };
        let call_default = if argc == 2 {
            match st.regs[arg1 as usize].as_some() {
                Some(default) => default.clone(),
                None => return Ok(NextCallOutcome::Generic),
            }
        } else {
            Value::unset()
        };
        match self.vm_try_enter_gen_drive(
            state_rc,
            None,
            call_default,
            dst,
            GEN_DRIVE_EXIT_CALL,
            st,
        )? {
            GenDriveEnter::Entered => Ok(NextCallOutcome::Driving),
            GenDriveEnter::Exhausted if argc == 2 => {
                Ok(NextCallOutcome::Done(st.regs[arg1 as usize].clone()))
            }
            GenDriveEnter::Exhausted | GenDriveEnter::Fallback(_) => Ok(NextCallOutcome::Generic),
        }
    }

    #[cold]
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn vm_exec_call_reg_slow(
        &mut self,
        code: &crate::bytecode::FnCode,
        dst: u32,
        func_reg: u32,
        arg0: u32,
        arg1: u32,
        argc: u8,
        st: &mut UnwindState,
    ) -> Result<TrampEnter<()>> {
        match self.call_reg_cached_slow(
            st.regs,
            *st.num_locals,
            func_reg,
            arg0,
            arg1,
            argc,
            code,
            *st.pc - 1,
        ) {
            Ok(value) => {
                st.regs[dst as usize] = value;
                Ok(TrampEnter::Fallback(()))
            }
            Err(err) => Ok(TrampEnter::VmErr(err)),
        }
    }

    /// Out-of-line dispatcher for fused [`Insn::DictGetAddStore`] (#4210).
    ///
    /// Fast path: single `RefCell` borrow, single hash, and single
    /// `raw_entry_mut_v1` probe via [`Value::dict_get_add_store_inline_int`]
    /// when hooks are inactive, the receiver is an exact `dict`, the key is a
    /// pure `str` or inline `int`, and the default/existing/delta operands are
    /// inline `int`/`bool` with no `i64` overflow. Falls back to exact 3-step
    /// Python semantics otherwise.
    #[inline(never)]
    fn exec_dict_get_add_store_insn(
        &mut self,
        code: &crate::bytecode::FnCode,
        desc_idx: crate::bytecode::DescIdx,
        site_pc: usize,
        regs: &mut RegSlice,
    ) -> Result<()> {
        let desc = code.descs[desc_idx as usize].as_dict_get_add_store();
        if self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS == 0 {
            let dict_val = &regs[desc.dict_reg as usize];
            let key_val = &regs[desc.key_reg as usize];
            let default_val = &regs[desc.default_reg as usize];
            if !dict_val.is_unset() && !key_val.is_unset() && !default_val.is_unset() {
                let default_i64 = if let Some(n) = default_val.as_inline_int() {
                    Some(n)
                } else if default_val.is_bool() {
                    Some(i64::from(default_val.as_bool()))
                } else {
                    None
                };
                let delta_i64 = if desc.delta_const_idx == u16::MAX {
                    Some(i64::from(desc.delta_imm))
                } else {
                    code.consts
                        .get(desc.delta_const_idx as usize)
                        .and_then(|c| {
                            if let Some(n) = c.as_inline_int() {
                                Some(n)
                            } else if c.is_bool() {
                                Some(i64::from(c.as_bool()))
                            } else {
                                None
                            }
                        })
                };
                if let (Some(default_i64), Some(delta_i64)) = (default_i64, delta_i64)
                    && dict_val.dict_get_add_store_inline_int(key_val, default_i64, delta_i64)
                {
                    return Ok(());
                }
            }
        }
        self.exec_dict_get_add_store_slow(code, site_pc, regs, desc, code.num_locals)
    }

    /// Cold fallback for [`Insn::DictGetAddStore`] (#4210), preserving exact
    /// 3-step CPython 3.12.3 semantics:
    /// 1. `get_result = d.get(k, default)`
    /// 2. `sum_val = get_result + delta`
    /// 3. `d[k] = sum_val` (re-reading `regs[dict_reg]` and `regs[key_reg]` so
    ///    any namespace-mirror rebinding during steps 1–2 is observed).
    #[cold]
    #[inline(never)]
    fn exec_dict_get_add_store_slow(
        &mut self,
        code: &crate::bytecode::FnCode,
        site_pc: usize,
        regs: &mut RegSlice,
        desc: &crate::bytecode::DictGetAddStoreDesc,
        num_locals: u32,
    ) -> Result<()> {
        let method: &str = code
            .names
            .get(desc.method_name_idx as usize)
            .ok_or_else(|| {
                PyError::runtime(format!(
                    "bytecode error: name index {} out of range",
                    desc.method_name_idx
                ))
            })?
            .as_str();
        let dict_val = vm_read(regs, desc.dict_reg, num_locals)?;
        let key_val = vm_read(regs, desc.key_reg, num_locals)?;
        let default_val = vm_read(regs, desc.default_reg, num_locals)?;
        let get_result = if let Some(kind) =
            super::builtin_methods::BuiltinContainerKind::classify(Some(&dict_val))
                .filter(|kind| kind.supports_direct_method(method))
        {
            let empty_kw = pyrust_core::PyDict::default();
            self.dispatch_builtin_container_method(
                kind,
                dict_val,
                method,
                smallvec::smallvec![key_val, default_val],
                &empty_kw,
                false,
            )?
        } else if matches!(dict_val.kind(), ValueKind::Generator(_)) {
            self.call_generator_method(dict_val, method, vec![key_val, default_val])?
        } else {
            let method_val = self.get_attr(&dict_val, method)?;
            let cur_line = code.line_at(site_pc);
            Self::publish_frame_line_for_builtin(&method_val, code, site_pc);
            let pushed_line =
                cur_line != 0 && !matches!(method_val.kind(), ValueKind::BuiltinFunction(_));
            if pushed_line {
                self.cold
                    .call_site_lines
                    .push((regs.non_null_ptr().as_ptr(), cur_line));
            }
            let call_args = [
                ExpandedCallArg {
                    name: None,
                    value: key_val,
                },
                ExpandedCallArg {
                    name: None,
                    value: default_val,
                },
            ];
            let res = self.call_resolved_method(
                &dict_val,
                method_val,
                &call_args,
                super::builtin_methods::ResolvedMethodCallShape::Fused,
            );
            if pushed_line {
                self.cold.call_site_lines.pop();
            }
            res?
        };

        let delta_val = if desc.delta_const_idx == u16::MAX {
            Value::int(i64::from(desc.delta_imm))
        } else {
            code.consts
                .get(desc.delta_const_idx as usize)
                .cloned()
                .ok_or_else(|| {
                    PyError::runtime(format!(
                        "bytecode error: const index {} out of range",
                        desc.delta_const_idx
                    ))
                })?
        };
        let sum_val = self.eval_binary(get_result, crate::ast::BinaryOp::Add, delta_val)?;

        let mut temp_regs = [
            vm_read(regs, desc.dict_reg, num_locals)?,
            vm_read(regs, desc.key_reg, num_locals)?,
            sum_val,
        ];
        // SAFETY: `temp_regs` stays live on the stack for the entire
        // `exec_set_item` call, which never retains `temp_slice`.
        let mut temp_slice = unsafe { RegSlice::from_raw(temp_regs.as_mut_ptr(), temp_regs.len()) };
        self.exec_set_item(&mut temp_slice, 0, 0, 1, 2)
    }
}
