impl Interpreter {
    /// Execute one non-suspending bytecode frame.
    ///
    /// Script, class-body, and ordinary user-function callers all publish their
    /// own [`VmFrameView`] before entering here; frame-kind policy must be
    /// derived from that view rather than from call-site-specific VM metadata.
    /// `regs` must be pre-sized to `code.num_regs`, with any parameter slots
    /// already filled.
    /// Takes `RegSlice` (raw pointer + len) rather than `&mut [Value]` so that the
    /// `VmFrameView` raw pointer stored before this call does not alias an `&mut [Value]`
    /// that carries LLVM `noalias` (issue #547, PR #646 Copilot review).
    pub(super) fn run_bytecode(
        &mut self,
        code: &crate::bytecode::FnCode,
        regs: RegSlice,
    ) -> Result<Value> {
        self.run_bytecode_with_cells(code, regs, CellSlice::empty())
    }

    pub(super) fn run_bytecode_with_cells(
        &mut self,
        code: &crate::bytecode::FnCode,
        regs: RegSlice,
        cells: CellSlice,
    ) -> Result<Value> {
        let iters_init = if code.num_iters == 0 {
            ItersBuf::new()
        } else {
            smallvec::smallvec![None; code.num_iters as usize]
        };
        match self.run_bytecode_inner(
            code,
            regs,
            cells,
            iters_init,
            ExcHandlersBuf::new(),
            0,
            None,
            HandledExcBuf::new(),
            None,
            Vec::new(),
        )? {
            FrameOutcome::Returned(v) => Ok(v),
            FrameOutcome::Yielded { .. } => {
                unreachable!("run_bytecode called on a non-generator function")
            }
        }
    }

    /// Resume (or initialise) a generator by executing from `frame.pc` until
    /// the next yield or completion.  The sent value is `None` (equivalent to
    /// `next(g)`).  Returns:
    /// - `Ok(val)`  — generator yielded `val`; frame updated in-place
    /// - completion error — generator returned normally
    /// - `Err(other)` — propagating exception
    pub(crate) fn resume_generator(&mut self, frame: &mut GeneratorFrame) -> Result<Value> {
        self.resume_generator_with_exc(frame, None, Value::none())
    }

    /// Push a `VmFrameView` for an executing generator/coroutine frame.
    fn push_generator_frame_view(
        &mut self,
        frame: &mut GeneratorFrame,
    ) -> (std::ptr::NonNull<Value>, usize, CellSlice) {
        let regs_ptr = unsafe { std::ptr::NonNull::new_unchecked(frame.regs.as_mut_ptr()) };
        let regs_len = frame.regs.len();
        let cells_slice = CellSlice::from_slice(&frame.cells);
        self.vm_frame_views.push(VmFrameView::generator_frame(
            regs_ptr,
            regs_len,
            cells_slice,
            std::ptr::NonNull::from(&*frame),
        ));
        (regs_ptr, regs_len, cells_slice)
    }

    /// Resume a generator with an explicit sent value, optionally injecting
    /// `inject_exc` as if it had been raised at the current yield point.
    /// Underpins `generator.close()` (inject `GeneratorExit`),
    /// `generator.throw()` (inject user exception), and `generator.send()`
    /// (no injection, non-None `sent_value`).
    ///
    /// The `sent_value` is written to the destination register of the last
    /// `Yield` instruction before execution resumes.  For fresh generators
    /// (`frame.pc == 0`, never yielded yet) the sent value write is skipped
    /// because `yield_dst` is not yet meaningful.
    ///
    /// Returns:
    /// - `Ok(val)` — generator yielded `val`; frame updated in-place
    /// - completion error — generator returned normally
    /// - `Err(other)` — propagating exception
    pub(crate) fn resume_generator_with_exc(
        &mut self,
        frame: &mut GeneratorFrame,
        inject_exc: Option<PyError>,
        sent_value: Value,
    ) -> Result<Value> {
        if frame.done {
            // A done generator can't be resumed; if the caller is injecting an
            // exception, propagate it unchanged so close()/throw() can decide
            // how to handle it.
            if let Some(e) = inject_exc {
                return Err(e);
            }
            // Exhausted generator: StopIteration() with no args → .value is None.
            return Err(self.generator_completion_error(Vec::new())?);
        }

        // CPython (`gen_send_ex2`, FRAME_CREATED): injecting an exception into
        // a just-started (never-resumed) generator, coroutine, or async
        // generator closes it immediately and raises the thrown exception
        // verbatim without executing the body or applying PEP 479 wrapping
        // (issue #2983).
        if frame.pc == 0
            && let Some(exc) = inject_exc
        {
            frame.done = true;
            frame.fast_resumable.set(0);
            if self.vm_hooks_flags & VM_HOOK_MONITOR != 0 {
                // CPython still enters the frame to raise the exception there:
                // `PY_THROW`, `RAISE` and `PY_UNWIND` report it (issue #3859).
                let code = Rc::clone(&frame.code);
                let function = Rc::clone(&frame.function);
                return Err(self.vm_monitor_unstarted_throw(&code, &function, exc));
            }
            return Err(exc);
        }

        // PEP 380 throw forwarding: if we are suspended at a YieldFrom instruction
        // and an exception is being injected (generator.throw() / generator.close()),
        // forward the exception to the sub-iterator rather than injecting it into our
        // own body.  This matches CPython's implementation of the PEP 380 algorithm.
        //
        // Push this delegating generator's `VmFrameView` around the forwarding
        // call so `sys._getframe()` / `f_back` walks inside a sub-generator
        // handler observe every delegator frame on the stack (issue #3029).
        if let Some(ref exc) = inject_exc
            && let Some(crate::bytecode::Insn::YieldFrom {
                iter_reg,
                sent_reg,
                result_reg,
            }) = frame.code.insns.get(frame.pc)
        {
            let iter_reg = *iter_reg;
            let sent_reg = *sent_reg;
            let result_reg = *result_reg;
            let iter_val = frame.regs[iter_reg as usize].clone();
            let previous_env = std::mem::replace(&mut self.env, Rc::clone(&frame.function.env));
            self.push_generator_frame_view(frame);
            let saved_frames = pyrust_core::take_captured_error_frames();
            // A plain generator closes its sub-iterator on `GeneratorExit`
            // rather than throwing into it (#3739); async frames forward the
            // throw, as CPython's `athrow` / `aclose` do.
            let forward_result = if !frame.is_coroutine && exc.class_name_is("GeneratorExit") {
                Err(self.yield_from_close_on_genexit(&iter_val, exc.clone()))
            } else {
                self.yield_from_throw_forward(&iter_val, exc.clone())
            };
            self.sync_top_generator_frame_cache_if_present();
            self.vm_frame_views.pop();
            self.env = previous_env;
            match forward_result {
                Ok(yielded) => {
                    if saved_frames.is_some() {
                        pyrust_core::restore_captured_error_frames(saved_frames);
                    }
                    // Sub-iterator caught the exception and yielded: yield this value
                    // to the outer caller, remaining suspended at YieldFrom.
                    frame.regs[sent_reg as usize] = Value::none();
                    return Ok(yielded);
                }
                Err(ref e) if is_stop_iteration_error(e) => {
                    // Sub-iterator returned after handling the throw.
                    // Extract the return value and store in result_reg, then let
                    // the generator body continue after the YieldFrom.
                    let stop_val = extract_stop_iteration_value(e);
                    pyrust_core::restore_captured_error_frames(saved_frames);
                    frame.regs[result_reg as usize] = stop_val.unwrap_or_else(Value::none);
                    // Advance past the YieldFrom instruction so the VM resumes
                    // at the instruction after it.
                    frame.pc += 1;
                    frame.fast_resumable.set(0);
                    // Fall through to the normal resume path with no injection
                    // and None sent value (the result is already in result_reg).
                    // We drop inject_exc by reconstructing as None below.
                    return self.resume_generator_with_exc(frame, None, Value::none());
                }
                Err(e) => {
                    // Sub-iterator did not handle the exception (or raised a new
                    // one): inject into our own body via the normal path.
                    // Fall through to the regular VM run with this exception.
                    // We need to inject the exception into the generator body.
                    // Use the normal pending_inject path: advance past YieldFrom
                    // and inject the exception as if it was raised there.
                    frame.pc += 1;
                    frame.fast_resumable.set(0);
                    return self.resume_generator_with_exc(frame, Some(e), Value::none());
                }
            }
        }

        // Write the sent value into the yield destination register.
        // Skipped for fresh generators (pc == 0) because yield_dst is not
        // yet initialised and the generator body hasn't reached its first yield.
        if frame.pc != 0 {
            frame.regs[frame.yield_dst as usize] = sent_value;
        }

        match self.run_generator_frame(frame, inject_exc, None)? {
            GenRunExit::Yielded(value) => Ok(value),
            GenRunExit::Returned(ret_val) => {
                // CPython synthesises `StopIteration()` with *empty* args when a
                // generator returns `None` (falls off the end or `return`/`return
                // None`); only a non-None return value is passed as the single
                // arg, so `.args` is `()` rather than `(None,)` in the common
                // case (`.value` is `None` either way).
                let args = if ret_val.is_none() {
                    vec![]
                } else {
                    vec![ret_val]
                };
                Err(self.generator_completion_error(args)?)
            }
        }
    }

    /// Drain a generator frame to exhaustion into `items` for a native
    /// consumer (`collect_iterable`: `list()`, `tuple()`, `sorted()`,
    /// `set()`, `str.join()`, unpacking) in one VM entry (#3914).
    ///
    /// The frame runs with a [`CollectSink`](crate::interpreter::CollectSink)
    /// installed: a plain `yield` in it appends its value to `items` and
    /// resumes the body at once, which is what each `next()` resume would
    /// deliver, instead of leaving the VM and re-entering it per element.
    /// A return ends the drain without
    /// materialising `StopIteration`, as CPython's `list_extend` treats an
    /// exhausted `tp_iternext`. A yield the sink does not take (`yield from`,
    /// or one after a frame-event hook was armed mid-drain) leaves the VM as
    /// usual and the frame is entered again. While `sys.settrace`,
    /// `sys.setprofile` or `sys.monitoring` is armed every element goes
    /// through [`Interpreter::resume_generator`], so the hooks observe each
    /// resume and yield.
    pub(crate) fn resume_generator_collect(
        &mut self,
        frame: &mut GeneratorFrame,
        items: &mut Vec<Value>,
    ) -> Result<()> {
        while !frame.done {
            if self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS != 0 {
                match self.resume_generator(frame) {
                    Ok(yielded) => items.push(yielded),
                    Err(ref error) if is_stop_iteration_error(error) => break,
                    Err(error) => return Err(error),
                }
                continue;
            }
            // The `None` a `next()` resume sends (a fresh frame, `pc == 0`,
            // has no yield destination yet).
            if frame.pc != 0 {
                frame.regs[frame.yield_dst as usize] = Value::none();
            }
            match self.run_generator_frame(
                frame,
                None,
                Some(crate::interpreter::CollectTarget::Items(
                    std::ptr::NonNull::from(&mut *items),
                )),
            )? {
                GenRunExit::Yielded(yielded) => items.push(yielded),
                GenRunExit::Returned(_) => break,
            }
        }
        Ok(())
    }

    /// Resume a generator frame for `sum()` with `fold` installed as its
    /// numeric fold sink (#4073), until it yields a value the fold does not
    /// take or is exhausted.
    ///
    /// A plain `yield` of a value [`NumericFold::try_add_fast`] accepts adds
    /// it and resumes the body at once with the `None` a `next()` sends, as
    /// [`Interpreter::resume_generator_collect`] does for `list()`. Any other
    /// value suspends the frame through the ordinary yield and comes back as
    /// `Ok(Some(value))`, so `sum()` adds it while the generator is
    /// suspended: user `__add__` / `__radd__` code then runs between two
    /// resumes, interleaved with the body exactly as under CPython's
    /// `PyIter_Next` loop, and may itself call `next(g)`. `Ok(None)` means
    /// the frame returned (its return value is dropped, as `sum()` drops the
    /// `StopIteration` of an exhausted iterator) or had already finished.
    ///
    /// While `sys.settrace`, `sys.setprofile` or `sys.monitoring` is armed
    /// this is one [`Interpreter::resume_generator`] step, so the hooks see
    /// every resume and yield; a yield after a hook is armed mid-fold leaves
    /// the VM for the same reason.
    ///
    /// [`NumericFold::try_add_fast`]: crate::interpreter::NumericFold::try_add_fast
    pub(crate) fn resume_generator_fold(
        &mut self,
        frame: &mut GeneratorFrame,
        fold: &mut crate::interpreter::NumericFold,
    ) -> Result<Option<Value>> {
        if frame.done {
            return Ok(None);
        }
        if self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS != 0 {
            return match self.resume_generator(frame) {
                Ok(yielded) => Ok(Some(yielded)),
                Err(ref error) if is_stop_iteration_error(error) => Ok(None),
                Err(error) => Err(error),
            };
        }
        // The `None` a `next()` resume sends (a fresh frame, `pc == 0`, has
        // no yield destination yet).
        if frame.pc != 0 {
            frame.regs[frame.yield_dst as usize] = Value::none();
        }
        match self.run_generator_frame(
            frame,
            None,
            Some(crate::interpreter::CollectTarget::NumericFold(
                std::ptr::NonNull::from(fold),
            )),
        )? {
            GenRunExit::Yielded(yielded) => Ok(Some(yielded)),
            GenRunExit::Returned(_) => Ok(None),
        }
    }

    /// One step of `sum()` folding the numeric yields of `iterator` (#4073).
    ///
    /// Only a plain generator whose frame is suspended or fresh is driven
    /// ([`Interpreter::resume_generator_fold`]); its state cell stays
    /// mutably borrowed for the step, so a re-entrant `next(g)` / `sum(g)`
    /// from inside the body raises the already-executing error, and is
    /// released before the step returns, so `sum()`'s own `__add__` calls
    /// see a suspended generator. Anything else, including a generator that
    /// is executing (the caller's ordinary `next()` then raises the
    /// already-executing error), is [`GenFoldStep::Unsupported`].
    ///
    /// Captured traceback frames are handled as in `try_call_next`: an
    /// error propagates with its own frames, while a yielded value or the
    /// end of the generator leaves the caller's frames as they were.
    ///
    /// [`GenFoldStep::Unsupported`]: crate::interpreter::GenFoldStep::Unsupported
    pub(crate) fn fold_generator_sum_step(
        &mut self,
        iterator: &Value,
        fold: &mut crate::interpreter::NumericFold,
    ) -> Result<crate::interpreter::GenFoldStep> {
        use crate::interpreter::GenFoldStep;
        if !is_plain_generator_value(iterator) {
            return Ok(GenFoldStep::Unsupported);
        }
        let ValueKind::Generator(state) = iterator.kind() else {
            return Ok(GenFoldStep::Unsupported);
        };
        let Ok(mut borrow) = state.try_borrow_mut() else {
            return Ok(GenFoldStep::Unsupported);
        };
        let Some(frame) = borrow.downcast_mut::<GeneratorFrame>() else {
            return Ok(GenFoldStep::Unsupported);
        };
        if frame.is_coroutine {
            return Ok(GenFoldStep::Unsupported);
        }
        let saved = pyrust_core::take_captured_error_frames();
        let step = self.resume_generator_fold(frame, fold)?;
        drop(borrow);
        Ok(match step {
            Some(yielded) => {
                if saved.is_some() {
                    pyrust_core::restore_captured_error_frames(saved);
                }
                GenFoldStep::Yielded(yielded)
            }
            None => {
                pyrust_core::restore_captured_error_frames(saved);
                GenFoldStep::Exhausted
            }
        })
    }

    /// Run a generator frame natively from `frame.pc` until it yields out of
    /// the VM, returns, or raises, with its env, frame view, persisted
    /// exception state, frame-event hooks, and traceback recording around the
    /// dispatch loop. `inject_exc` is raised at the suspended yield first.
    /// With `sink`, the frame's plain yields feed it without leaving the VM
    /// ([`Interpreter::resume_generator_collect`],
    /// [`Interpreter::resume_generator_fold`]).
    ///
    /// On return the frame is marked done and its return value stashed for
    /// `YieldFrom`; on an error it is marked done and an escaping
    /// `StopIteration` is PEP 479-wrapped.
    fn run_generator_frame(
        &mut self,
        frame: &mut GeneratorFrame,
        inject_exc: Option<PyError>,
        sink: Option<crate::interpreter::CollectTarget>,
    ) -> Result<GenRunExit> {
        // Swap the saved env in.
        let previous_env = std::mem::replace(&mut self.env, Rc::clone(&frame.function.env));

        // PEP 3134: hand the generator's persisted exception state into
        // `run_bytecode_inner`, which will push it onto
        // `handled_exc_stack` AFTER capturing the caller's base depth.
        // The matching split-off on a subsequent yield, plus the
        // wrapper's truncate-on-exit, then keep the caller's view of
        // `handled_exc_stack` untouched throughout.
        let (gen_exc_handlers, gen_handled, gen_active, gen_exc_saved_active) =
            frame.take_resume_exc_state();

        // Issue #483/#486/#547: publish this generator's `VmFrameView` before
        // constructing `RegSlice`.
        let (regs_ptr, regs_len, cells_slice) = self.push_generator_frame_view(frame);
        // SAFETY: regs_ptr is valid for regs_len Values for the lifetime of
        // frame.regs (which outlives this call).  No &mut [Value] referencing
        // frame.regs is held while the dispatch loop runs; RegSlice (raw
        // pointer + len) is used instead, removing the LLVM noalias constraint
        // that made the VmFrameView dereferences UB (issue #547).
        let regs_slice = unsafe { RegSlice::from_raw(regs_ptr.as_ptr(), regs_len) };
        // Issue #2445: when injecting an exception (generator.throw()/close()),
        // seed the dispatch loop's `cur_line` with the suspended yield line so a
        // traceback for an exception caught inside the body reports the yield
        // line rather than the caller's throw call site.  Only relevant once the
        // generator has yielded at least once (pc != 0 ⇒ suspended_pc set).
        if inject_exc.is_some() && frame.pc != 0 {
            pyrust_core::set_current_vm_line(frame.code.line_at(frame.suspended_pc as usize));
        }
        let mut inject_exc = inject_exc;
        let call_hook_res = if self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS != 0 {
            let entry = match &inject_exc {
                _ if frame.pc == 0 => FrameEntryKind::Start,
                Some(_) => FrameEntryKind::Throw,
                None => FrameEntryKind::Resume(frame.suspended_pc as usize),
            };
            let res = self.vm_hook_frame_entry(&frame.code, entry);
            // `sys.monitoring` `PY_THROW`: its callback may replace the
            // exception the body is about to receive (issue #3859).
            if res.is_ok()
                && self.vm_hooks_flags & VM_HOOK_MONITOR != 0
                && let Some(err) = inject_exc.take()
            {
                inject_exc =
                    Some(self.vm_monitor_throw(&frame.code, frame.suspended_pc as usize, err));
            }
            res
        } else {
            Ok(())
        };
        let result = match (call_hook_res, sink) {
            (Ok(()), None) => self.run_bytecode_inner(
                &frame.code,
                regs_slice,
                cells_slice,
                std::mem::take(&mut frame.iters),
                gen_exc_handlers,
                frame.pc,
                inject_exc,
                gen_handled,
                gen_active,
                gen_exc_saved_active,
            ),
            (Ok(()), Some(target)) => {
                let mut scope = CollectSinkScope::enter(
                    self,
                    crate::interpreter::CollectSink {
                        frame_regs: regs_ptr,
                        target,
                    },
                );
                scope.run_bytecode_inner(
                    &frame.code,
                    regs_slice,
                    cells_slice,
                    std::mem::take(&mut frame.iters),
                    gen_exc_handlers,
                    frame.pc,
                    inject_exc,
                    gen_handled,
                    gen_active,
                    gen_exc_saved_active,
                )
            }
            (Err(e), _) => Err(e),
        };
        let result = if self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS != 0 {
            let exit = match &result {
                Ok(FrameOutcome::Yielded { value, .. }) => FrameExitKind::Yield(value),
                Ok(FrameOutcome::Returned(value)) => FrameExitKind::Return(value),
                Err(err) => FrameExitKind::Unwind(err),
            };
            match self.vm_hook_function_return(&frame.code, exit) {
                Ok(()) => result,
                Err(e) => Err(e),
            }
        } else {
            result
        };
        // Lazy traceback: record the generator frame's `FrameInfo` only when an
        // exception propagated out of the body (issue #908).  On yield
        // (Ok(Yielded)) the body suspended successfully — nothing to record.
        if result.is_err() {
            self.record_escaped_vm_frame_traceback(
                &frame.code,
                &frame.function,
                Some(&frame.fn_name),
            );
        } else {
            self.sync_top_generator_frame_cache_if_present();
        }
        self.vm_frame_views.pop();

        // Restore env.
        self.env = previous_env;

        match result {
            Ok(FrameOutcome::Yielded { value, saved }) => {
                // Generator suspended: restore frame state from the outcome.
                let saved = *saved;
                frame.iters = saved.iters;
                frame.pc = saved.pc;
                frame.store_yield_exc_state(
                    saved.exc_handlers,
                    saved.handled_exc_slice,
                    saved.active_exception,
                    saved.exc_saved_active_slice,
                );
                frame.yield_dst = saved.yield_dst;
                frame.suspended_pc = saved.suspended_pc;
                frame.refresh_fast_resumable();
                if frame.fast_resumable.get() == 1
                    && !frame
                        .code
                        .insns
                        .iter()
                        .any(|insn| matches!(insn, crate::bytecode::Insn::YieldFrom { .. }))
                {
                    frame.fast_resumable.set(2);
                }
                Ok(GenRunExit::Yielded(value))
            }
            Ok(FrameOutcome::Returned(ret_val)) => {
                // Generator returned normally (fell off end or hit explicit `return`).
                // Stash the return value so Insn::YieldFrom can extract it as
                // StopIteration.value (PEP 380 §3 step 4).
                frame.last_return_value = Some(ret_val.clone());
                frame.done = true;
                frame.fast_resumable.set(0);
                if frame.has_frame_cache() {
                    self.link_finished_generator_frame_back(frame);
                }
                if self.vm_hooks_flags & VM_HOOK_FINALIZER_ARMED != 0 {
                    frame.release_locals();
                }
                Ok(GenRunExit::Returned(ret_val))
            }
            Err(e) => {
                // Propagating exception or other error.
                frame.done = true;
                frame.fast_resumable.set(0);
                if self.vm_hooks_flags & VM_HOOK_FINALIZER_ARMED != 0 {
                    frame.release_locals();
                }
                // PEP 479 (enforced since Python 3.7): if a StopIteration (or
                // any subclass) escapes from a generator frame, convert it to
                // RuntimeError("generator raised StopIteration").  The original
                // exception becomes the __cause__ of the RuntimeError.
                Err(self.pep479_wrap_stop_iteration(e))
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn run_bytecode_inner(
        &mut self,
        code: &crate::bytecode::FnCode,
        regs: RegSlice,
        cells: CellSlice,
        iters_init: ItersBuf,
        exc_handlers_init: ExcHandlersBuf,
        start_pc: usize,
        // When `Some`, dispatched through the existing exception-handler stack
        // before executing the first instruction.  Used by
        // `resume_generator_with_exc` to inject `GeneratorExit` (for `close()`)
        // or a user-supplied exception (for `throw()`) at the current yield.
        inject_exc: Option<PyError>,
        // For generator resumes: this frame's persisted slice of
        // `handled_exc_stack` (PEP 3134) and the `active_exception` it had
        // at the last yield, both stashed in the `GeneratorFrame`.  The
        // wrapper pushes the slice onto `self.handled_exc_stack` AFTER
        // capturing the caller's base depth, so the slice is treated as
        // belonging to this frame; the next yield re-captures it via
        // `split_off(exc_ctx_frame_base)`.  Pass `HandledExcBuf::new()` and `None`
        // for fresh, non-generator invocations.
        gen_handled_slice: HandledExcBuf,
        gen_active_exception: Option<Value>,
        // Parallel save-stack for `active_exception` across nested except blocks
        // within this generator frame.  Split off at yield and re-extended on
        // resume.  Pass `Vec::new()` for non-generator invocations.
        gen_exc_saved_active: Vec<ExcSavedState>,
    ) -> Result<FrameOutcome> {
        // Record per-frame exception state at entry.  On any exit path
        // restore so the caller's frame sees the same `active_exception`
        // it left behind, regardless of whether this callee raised,
        // returned, ran past the end, or yielded.
        //
        // For yields, the `Yield` opcode itself has already split the
        // generator's slice of `handled_exc_stack` off into the returned
        // `FrameOutcome::Yielded::saved` and cleared `active_exception`,
        // so the stack length is back at the caller's depth.  For non-yield exits, truncate
        // any leftover handler-stack entries.  In both cases re-install
        // the caller's `active_exception`, since the generator's view of
        // it must never persist outside this frame.
        let exc_ctx_entry_depth = self.handled_exc_stack.len();
        let exc_saved_active_entry_depth = self.exc_saved_active.len();
        let saved_active = self.active_exception.clone();
        let tramp_arena_entry_len = self.tramp_arena.len();
        let tramp_stack_entry_len = self.tramp_stack.len();
        let gen_drive_entry_len = self.gen_drive_stack.len();
        // Save and reset push_exc_ctx_marks: PushExcContext/PopExcContext are
        // always emitted as matched pairs within a single function body, but if
        // the block raises out of the frame, PopExcContext is never executed.
        // Scoping the marks vector to this frame keeps outer frames intact.
        let saved_push_exc_ctx_marks = std::mem::take(&mut self.cold.push_exc_ctx_marks);

        let result = self.run_bytecode_inner_impl(
            code,
            regs,
            cells,
            iters_init,
            exc_handlers_init,
            start_pc,
            inject_exc,
            gen_handled_slice,
            gen_active_exception,
            gen_exc_saved_active,
        );

        debug_assert_eq!(
            self.tramp_stack.len(),
            tramp_stack_entry_len,
            "tramp_stack imbalanced across run_bytecode_inner_impl"
        );
        debug_assert_eq!(
            self.gen_drive_stack.len(),
            gen_drive_entry_len,
            "gen_drive_stack imbalanced across run_bytecode_inner_impl"
        );
        debug_assert_eq!(
            self.tramp_arena.len(),
            tramp_arena_entry_len,
            "tramp_arena imbalanced across run_bytecode_inner_impl"
        );
        if self.tramp_arena.len() > tramp_arena_entry_len {
            Value::truncate_values(&mut self.tramp_arena, tramp_arena_entry_len);
        }

        // For `Yielded`, the `Yield` opcode already stripped the generator's
        // exc-stack entries and cleared `active_exception` before returning, so
        // `handled_exc_stack` is already at `exc_ctx_entry_depth` on that path.
        // `truncate` is idempotent so it's safe to call in every branch.
        self.handled_exc_stack.truncate(exc_ctx_entry_depth);
        self.exc_saved_active.truncate(exc_saved_active_entry_depth);
        self.active_exception = saved_active;
        self.cold.push_exc_ctx_marks = saved_push_exc_ctx_marks;
        if self.vm_hooks_flags & (VM_HOOK_SAFEPOINT | VM_HOOK_FINALIZER_ARMED) != 0
            && pyrust_core::has_pending_hook_work()
        {
            self.drain_frame_exit_hooks();
        }
        result
    }

    /// Park a consumer's non-empty `iter_next_cache` on [`PARKED_ITER_CACHES`]
    /// while a loop-bearing generator drives on `gen_drive_stack` (#4133).
    #[cold]
    #[inline(never)]
    fn vm_gen_drive_park_iter_cache(iter_next_cache: &mut IterCacheBuf) -> u32 {
        let cache = std::mem::take(iter_next_cache);
        PARKED_ITER_CACHES.with_borrow_mut(|stack| {
            let handle = stack.len();
            debug_assert!(handle < NO_PARKED_ITER_CACHE as usize);
            stack.push(cache);
            handle as u32
        })
    }

    /// Restore a consumer's parked `iter_next_cache` from
    /// [`PARKED_ITER_CACHES`] when the driven generator yields, returns, or
    /// unwinds (#4133).
    #[cold]
    #[inline(never)]
    fn vm_gen_drive_unpark_iter_cache(handle: u32, iter_next_cache: &mut IterCacheBuf) {
        let parked = PARKED_ITER_CACHES.with_borrow_mut(|stack| {
            stack.truncate(handle as usize + 1);
            debug_assert_eq!(stack.len(), handle as usize + 1);
            stack.pop()
        });
        if let Some(cache) = parked {
            *iter_next_cache = cache;
        }
    }

    /// Cold combined restore/clear for `iter_next_cache` when a loop-bearing
    /// driven generator yields, keeping `vm_gen_drive_yield` compact inside
    /// `run_bytecode_inner_impl`.
    #[cold]
    #[inline(never)]
    fn vm_gen_drive_restore_iter_cache(handle: u32, iter_next_cache: &mut IterCacheBuf) {
        if handle != NO_PARKED_ITER_CACHE {
            Self::vm_gen_drive_unpark_iter_cache(handle, iter_next_cache);
        } else {
            iter_next_cache.clear();
        }
    }

    /// Single-borrow generator-drive entry (#2253, #4133): verify eligibility
    /// and check out the generator's `GeneratorFrame` under one
    /// `try_borrow_mut()`, swap `iters` in place (only when `num_iters != 0`),
    /// park `iter_next_cache` only when non-empty, avoid `Env` RC churn when
    /// `Rc::ptr_eq`, and publish the slim `GenDriveFrame` + `VmFrameView`.
    ///
    /// Returns:
    /// - `Ok(GenDriveEnter::Entered)` — dispatch state switched to generator.
    /// - `Ok(GenDriveEnter::Exhausted)` — generator already finished.
    /// - `Ok(GenDriveEnter::Fallback(state_rc))` — ineligible; caller uses
    ///   generic resume.
    /// - `Err(err)` — recursion limit reached.
    #[inline(always)]
    fn vm_try_enter_gen_drive_impl(
        &mut self,
        state_rc: Rc<GeneratorCell>,
        sent: Option<Value>,
        call_default: Value,
        dst: u32,
        exit_pc: usize,
        st: &mut UnwindState,
    ) -> Result<GenDriveEnter> {
        // Gate matching `TrampFrame`: decline when frame hooks are armed or
        // the consumer holds active dynamic `exc_handlers` (zero-cost-table
        // `try:` leaves `exc_handlers` empty and stays eligible!).
        if self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS != 0 || !st.exc_handlers.is_empty() {
            return Ok(GenDriveEnter::Fallback(state_rc));
        }
        // Single `try_borrow_mut()` checkout: prove `*b` is this cell's
        // `Box<GeneratorFrame>` via its stable `frame_ptr()` (avoiding a
        // `<dyn Any>::type_id()` vtable call), check precomputed 1-byte
        // `fast_resumable` flag (skipping 6 eligibility checks on hot
        // suspended resumes), claim a recursion-depth slot via cached
        // `call_depth_cell`, replace with ZST `GenDriving`, and convert
        // `Box<dyn Any>` directly without a second `TypeId` downcast (#4167).
        let (depth_guard, mut gframe, was_fast_resumable) = {
            let Ok(mut b) = state_rc.try_borrow_mut() else {
                return Ok(GenDriveEnter::Fallback(state_rc));
            };
            let Some(expected_ptr) = state_rc.frame_ptr() else {
                drop(b);
                return Ok(GenDriveEnter::Fallback(state_rc));
            };
            let raw_data: *const () = (&**b as *const dyn std::any::Any).cast();
            if !std::ptr::eq(raw_data, expected_ptr.as_ptr()) {
                drop(b);
                return Ok(GenDriveEnter::Fallback(state_rc));
            }
            debug_assert!(b.is::<GeneratorFrame>());
            // SAFETY: `Value::generator_frame` records the heap address of the
            // `Box<GeneratorFrame>` stored in `state`, and the only other value
            // ever swapped into `state` is ZST `Box<GenDriving>` (whose data
            // pointer is `NonNull::dangling()`, never equal to `expected_ptr`).
            let frame: &mut GeneratorFrame =
                unsafe { &mut *(&mut **b as *mut dyn std::any::Any as *mut GeneratorFrame) };
            let fr = frame.fast_resumable.get();
            if fr == 0 {
                if frame.is_coroutine {
                    drop(b);
                    return Ok(GenDriveEnter::Fallback(state_rc));
                }
                if frame.done {
                    return Ok(GenDriveEnter::Exhausted);
                }
                if frame.code.has_exc_handlers
                    || (frame.pc == 0 && sent.as_ref().is_some_and(|v| !v.is_none()))
                    || frame.has_exc_state_mut()
                    || matches!(
                        frame.code.insns.get(frame.pc),
                        Some(crate::bytecode::Insn::YieldFrom { .. })
                    )
                {
                    drop(b);
                    return Ok(GenDriveEnter::Fallback(state_rc));
                }
            } else {
                debug_assert!(!frame.is_coroutine);
                debug_assert!(!frame.done);
                debug_assert!(!frame.code.has_exc_handlers);
                debug_assert!(frame.pc != 0);
                debug_assert!(!frame.has_exc_state_mut());
                debug_assert!(!frame.has_frame_cache());
                debug_assert!(!matches!(
                    frame.code.insns.get(frame.pc),
                    Some(crate::bytecode::Insn::YieldFrom { .. })
                ));
                if fr == 2 {
                    debug_assert!(
                        !frame
                            .code
                            .insns
                            .iter()
                            .any(|insn| matches!(insn, crate::bytecode::Insn::YieldFrom { .. }))
                    );
                }
            }
            // SAFETY: `st.call_depth_cell` was obtained from `call_depth_cell()`
            // on the current OS thread at `run_bytecode_inner_impl` entry.
            let Some(depth_guard) = (unsafe {
                CallDepthGuard::try_enter_with(st.call_depth_cell, max_call_depth(self))
            }) else {
                drop(b);
                return Err(self.recursion_limit_error()?);
            };
            let taken = std::mem::replace(&mut *b, Box::new(GenDriving) as Box<dyn std::any::Any>);
            drop(b);
            // SAFETY: `raw_data == expected_ptr` above proved `taken` is the
            // cell's `Box<GeneratorFrame>`, eliminating `<dyn Any>::type_id()`.
            let gframe = unsafe { Box::from_raw(Box::into_raw(taken) as *mut GeneratorFrame) };
            (depth_guard, gframe, fr != 0)
        };
        // Deliver the sent value to a suspended generator (skipped for fresh
        // `pc == 0`). `Insn::Yield` already populated `regs[yield_dst]` with
        // `Value::none()` before suspending, so when `sent` is `None` (`for` /
        // `next()`) on a fast-resumable frame (no materialized `gi_frame`), skip
        // the redundant `Value::none()` overwrite.
        if let Some(sent_val) = sent {
            if was_fast_resumable || gframe.pc != 0 {
                gframe.regs[gframe.yield_dst as usize] = sent_val;
            }
        } else if !was_fast_resumable && gframe.pc != 0 {
            gframe.regs[gframe.yield_dst as usize] = Value::none();
        } else if gframe.pc != 0 {
            debug_assert!(gframe.regs[gframe.yield_dst as usize].is_none());
        }
        let gen_regs_ptr = unsafe { std::ptr::NonNull::new_unchecked(gframe.regs.as_mut_ptr()) };
        let gen_regs_len = gframe.regs.len();
        let gen_cells_slice = CellSlice::from_slice(&gframe.cells);
        // Reserve both slots first so neither `VmFrameView` nor `GenDriveFrame`
        // passes through a stack temporary (#4028).
        self.vm_frame_views.reserve(1);
        self.gen_drive_stack.reserve(1);
        let view = VmFrameView::generator_frame(
            gen_regs_ptr,
            gen_regs_len,
            gen_cells_slice,
            std::ptr::NonNull::from(&*gframe),
        );
        // SAFETY: `reserve(1)` above guarantees a spare slot at `len()`.
        unsafe {
            let len = self.vm_frame_views.len();
            self.vm_frame_views.as_mut_ptr().add(len).write(view);
            self.vm_frame_views.set_len(len + 1);
        }
        // SAFETY: `gframe` lives inside `GenDriveFrame::gframe` on
        // `gen_drive_stack` for the entire drive, keeping `gframe.code` alive
        // without cloning/dropping its `Rc`.
        let gen_code_ptr: *const crate::bytecode::FnCode = Rc::as_ptr(&gframe.code);
        let gen_num_locals = gframe.code.num_locals;
        let gen_pc = gframe.pc;
        let saved_env = if Rc::ptr_eq(&self.env, &gframe.function.env) {
            None
        } else {
            Some(std::mem::replace(
                &mut self.env,
                Rc::clone(&gframe.function.env),
            ))
        };
        let parked_iter_cache = if gframe.code.num_iters != 0 {
            debug_assert_eq!(gframe.iters.len(), gframe.code.num_iters as usize);
            std::mem::swap(st.iters, &mut gframe.iters);
            if st.iter_next_cache.is_empty() {
                NO_PARKED_ITER_CACHE
            } else {
                Self::vm_gen_drive_park_iter_cache(st.iter_next_cache)
            }
        } else {
            NO_PARKED_ITER_CACHE
        };
        debug_assert!(self.tramp_stack.len() <= u32::MAX as usize);
        let tramp_floor = self.tramp_stack.len() as u32;
        let gen_regs = unsafe { RegSlice::from_raw(gen_regs_ptr.as_ptr(), gen_regs_len) };
        // Save the consumer onto `gen_drive_stack`, one field at a time into
        // the slot reserved above (#4028). [`gen_drive_frame_fields`] enforces
        // exhaustiveness at compile time.
        // SAFETY: the slot at `len()` is spare capacity, written in full
        // before `set_len` publishes it.
        unsafe {
            use std::ptr::addr_of_mut;
            let len = self.gen_drive_stack.len();
            let frame = self.gen_drive_stack.as_mut_ptr().add(len);
            addr_of_mut!((*frame)._depth_guard).write(depth_guard);
            addr_of_mut!((*frame).state_rc).write(state_rc);
            addr_of_mut!((*frame).gframe).write(gframe);
            addr_of_mut!((*frame).saved_regs).write(std::mem::replace(st.regs, gen_regs));
            addr_of_mut!((*frame).saved_cells).write(std::mem::replace(st.cells, gen_cells_slice));
            addr_of_mut!((*frame).saved_pc).write(*st.pc);
            addr_of_mut!((*frame).exit_pc).write(exit_pc);
            addr_of_mut!((*frame).call_default).write(call_default);
            addr_of_mut!((*frame).dst).write(dst);
            addr_of_mut!((*frame).saved_base).write(*st.tramp_active_base);
            addr_of_mut!((*frame).saved_code_ptr).write(*st.code_ptr);
            addr_of_mut!((*frame).saved_num_locals).write(*st.num_locals);
            addr_of_mut!((*frame).saved_env).write(saved_env);
            addr_of_mut!((*frame).parked_iter_cache).write(parked_iter_cache);
            addr_of_mut!((*frame).tramp_floor).write(tramp_floor);
            self.gen_drive_stack.set_len(len + 1);
        }
        *st.code_ptr = gen_code_ptr;
        *st.num_locals = gen_num_locals;
        *st.tramp_active_base = usize::MAX;
        *st.pc = gen_pc;
        Ok(GenDriveEnter::Entered)
    }

    /// Out-of-line entry point for [`Self::vm_try_enter_gen_drive_impl`] used
    /// by `next(g)` and `g.send(v)` call drives.
    #[inline(never)]
    fn vm_try_enter_gen_drive(
        &mut self,
        state_rc: Rc<GeneratorCell>,
        sent: Option<Value>,
        call_default: Value,
        dst: u32,
        exit_pc: usize,
        st: &mut UnwindState,
    ) -> Result<GenDriveEnter> {
        self.vm_try_enter_gen_drive_impl(state_rc, sent, call_default, dst, exit_pc, st)
    }

    /// Pop the top [`GenDriveFrame`] when its generator returns (#4028),
    /// reading it out of its slot field by field.
    #[inline(always)]
    fn vm_gen_drive_pop(&mut self) -> GenDriveFrame {
        let len = self
            .gen_drive_stack
            .len()
            .checked_sub(1)
            .expect("vm_gen_drive_pop on an empty gen_drive_stack");
        // SAFETY: the slot at `len` is the initialized top frame. `set_len`
        // hands its ownership to the reads below, and the struct literal
        // names every field, so each one is moved out exactly once.
        unsafe {
            use std::ptr::{addr_of, read};
            self.gen_drive_stack.set_len(len);
            let top = self.gen_drive_stack.as_ptr().add(len);
            GenDriveFrame {
                _depth_guard: read(addr_of!((*top)._depth_guard)),
                state_rc: read(addr_of!((*top).state_rc)),
                gframe: read(addr_of!((*top).gframe)),
                saved_regs: read(addr_of!((*top).saved_regs)),
                saved_cells: read(addr_of!((*top).saved_cells)),
                saved_pc: read(addr_of!((*top).saved_pc)),
                exit_pc: read(addr_of!((*top).exit_pc)),
                call_default: read(addr_of!((*top).call_default)),
                dst: read(addr_of!((*top).dst)),
                saved_base: read(addr_of!((*top).saved_base)),
                saved_code_ptr: read(addr_of!((*top).saved_code_ptr)),
                saved_num_locals: read(addr_of!((*top).saved_num_locals)),
                saved_env: read(addr_of!((*top).saved_env)),
                parked_iter_cache: read(addr_of!((*top).parked_iter_cache)),
                tramp_floor: read(addr_of!((*top).tramp_floor)),
            }
        }
    }

    /// Pop the frame view `vm_enter_gen_drive` published for the generator
    /// that is now switching back to its consumer (#4028). A generator view
    /// owns nothing (raw register, cell and frame pointers), so it is
    /// forgotten instead of going through the out-of-line `VmFrameView` drop
    /// glue; any other view is dropped as usual.
    #[inline(always)]
    fn vm_gen_drive_pop_frame_view(&mut self) {
        let len = self.vm_frame_views.len();
        if len != 0 {
            // SAFETY: `len - 1` is the initialized top frame view. A generator
            // view owns nothing (raw register, cell, and frame pointers), so
            // shrinking `len` skips copying the 48 B struct out only to forget it.
            unsafe {
                let top = &*self.vm_frame_views.as_ptr().add(len - 1);
                if top.gen_frame().is_some() {
                    self.vm_frame_views.set_len(len - 1);
                    return;
                }
            }
            self.vm_frame_views.pop();
        }
    }

    /// Unwind active trampolined frames on the error path, interleaving the call
    /// trampoline (#2234) and the generator trampoline (#2253).
    ///
    /// Pops call frames (recording each in the traceback, popping its frame view,
    /// restoring the caller's frame state) down to the current generator's
    /// `tramp_floor`, stopping early when a restored caller's exception table
    /// covers its call instruction: that handler catches the error
    /// (`Resume(pc)`), as it would a failed native call (#3571);
    /// if a gen-drive frame is then at the boundary, the error belongs to *its*
    /// consumer, so the generator is finalized (marked done, its traceback
    /// recorded, an escaping `StopIteration` PEP 479-wrapped), the consumer is
    /// restored, and the error is re-dispatched at the consumer's `ForIter` site
    /// through the consumer's handler stack — which either catches it
    /// (`Resume(pc)`) or lets it continue unwinding.  With both stacks empty this
    /// is the bottom frame's escape (`Escape(err)`).
    ///
    /// `#[cold]` + `#[inline(never)]`: keeping this whole body out of line is
    /// what prevents the ~180 `vm_try!` expansion sites from each carrying a copy
    /// of it in `run_bytecode_inner_impl`'s (debug) stack frame, which would
    /// overflow the native stack on deep non-trampolined recursion.
    #[cold]
    #[inline(never)]
    fn vm_unwind_error(&mut self, err: PyError, st: &mut UnwindState) -> UnwindOutcome {
        let line = unsafe { &**st.code_ptr }.line_at((*st.pc).wrapping_sub(1));
        let innermost_col = pyrust_core::get_current_vm_col_span();
        self.vm_unwind_error_at_impl(err, st, line, innermost_col, false)
    }

    /// Unwind after a trampolined or gen-driven frame's `Return` / `Yield` exit
    /// hook itself raised an error: skips firing `Unwind` on that innermost
    /// frame while still firing hooks for any outer frames it propagates into.
    #[cold]
    #[inline(never)]
    fn vm_unwind_error_skip_first_hook(
        &mut self,
        err: PyError,
        st: &mut UnwindState,
    ) -> UnwindOutcome {
        let line = unsafe { &**st.code_ptr }.line_at((*st.pc).wrapping_sub(1));
        let innermost_col = pyrust_core::get_current_vm_col_span();
        self.vm_unwind_error_at_impl(err, st, line, innermost_col, true)
    }

    /// Unwind trampolined and driven-generator frames starting from an already
    /// resolved `(line, innermost_col)` for the raising instruction (#3828).
    #[cold]
    #[inline(never)]
    fn vm_unwind_error_at(
        &mut self,
        err: PyError,
        st: &mut UnwindState,
        line: u32,
        innermost_col: Option<(u32, u32, u32, u32)>,
    ) -> UnwindOutcome {
        self.vm_unwind_error_at_impl(err, st, line, innermost_col, false)
    }

    #[cold]
    #[inline(never)]
    fn vm_unwind_error_at_impl(
        &mut self,
        mut err: PyError,
        st: &mut UnwindState,
        mut line: u32,
        mut innermost_col: Option<(u32, u32, u32, u32)>,
        mut skip_first_unwind_hook: bool,
    ) -> UnwindOutcome {
        loop {
            let floor = if self.gen_drive_stack.len() > st.gen_base {
                self.gen_drive_stack.last().unwrap().tramp_floor as usize
            } else {
                st.tramp_base
            };
            while self.tramp_stack.len() > floor {
                if skip_first_unwind_hook {
                    skip_first_unwind_hook = false;
                } else if self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS != 0 {
                    // SAFETY: `*st.code_ptr` borrows the unwinding callee's
                    // live immutable `FnCode` while its view is still on top
                    // of `self.vm_frame_views`.
                    let callee_code = unsafe { &**st.code_ptr };
                    if let Err(hook_err) =
                        self.vm_hook_function_return(callee_code, FrameExitKind::Unwind(&err))
                    {
                        err = hook_err;
                    }
                }
                // A `for` loop's trampolined `__next__` raised `StopIteration`
                // (#3682): the loop is over, nothing propagates.
                if self
                    .tramp_stack
                    .last()
                    .is_some_and(|top| top.dst & TRAMP_DST_FOR_ITER_NEXT != 0)
                    && is_stop_iteration_error(&err)
                {
                    return UnwindOutcome::Continue(self.vm_for_iter_next_exhausted(err, st));
                }
                // Pop the top `TrampFrame` field by field (avoiding an 88 B
                // stack move, mirroring `vm_tramp_return`, #4217).
                let (
                    depth_guard,
                    saved_regs,
                    saved_cells,
                    saved_pc,
                    saved_base,
                    saved_code_ptr,
                    saved_num_locals,
                    saved_env,
                    memo_key,
                    parked_iter_slots,
                ) = unsafe {
                    use std::ptr::{addr_of, read};
                    let new_len = self.tramp_stack.len() - 1;
                    self.tramp_stack.set_len(new_len);
                    let top = self.tramp_stack.as_ptr().add(new_len);
                    (
                        read(addr_of!((*top)._depth_guard)),
                        read(addr_of!((*top).saved_regs)),
                        read(addr_of!((*top).saved_cells)),
                        read(addr_of!((*top).saved_pc)),
                        read(addr_of!((*top).saved_base)),
                        read(addr_of!((*top).saved_code_ptr)),
                        read(addr_of!((*top).saved_num_locals)),
                        read(addr_of!((*top).saved_env)),
                        read(addr_of!((*top).memo_key)),
                        read(addr_of!((*top).parked_iter_slots)),
                    )
                };
                if let Some(key) = memo_key.as_deref() {
                    self.cancel_memoized_call(key);
                }
                // `*st.code_ptr` is already the popped callee's live `FnCode`,
                // owned by its `UserFunction` inside the top `VmFrameView`
                // until `view` is dropped below (#3828).
                let callee_code_ptr: *const crate::bytecode::FnCode = *st.code_ptr;
                let callee_is_inlined_comp = unsafe { &*callee_code_ptr }.is_inlined_comp;
                let tb_lineno = if line == 0 { None } else { Some(line) };
                let view_index = self.vm_frame_views.len().checked_sub(1);
                let has_frame_cache = view_index.is_some_and(|idx| {
                    self.vm_frame_caches
                        .as_deref()
                        .and_then(|caches| caches.get(idx))
                        .is_some_and(Option::is_some)
                });
                let (tb_locals, tb_frame, env_is_root) = if callee_is_inlined_comp {
                    (None, None, false)
                } else if !has_frame_cache
                    && let Some(idx) = view_index
                    && let Some(view) = self.vm_frame_views.get(idx)
                    && view.cells.is_empty()
                    && let Some(func) = view.function()
                    && func.env.borrow().parent.is_none()
                {
                    if func.local_index.is_empty() {
                        // Plain uncached callee with no cells, no named locals,
                        // and a root defining env (#3828).
                        (None, None, true)
                    } else {
                        // Plain uncached callee with named locals (e.g.
                        // `def raiser(x): raise ValueError(x)`): capture lazy
                        // fast locals directly without the cold
                        // `capture_unwinding_traceback_frame` hop and preserve
                        // `env_is_root = true` (#4217).
                        match crate::interpreter::capture_unwound_function_locals(view) {
                            crate::interpreter::UnwoundLocalsCapture::Lazy(locals) => {
                                (Some(locals), None, true)
                            }
                            crate::interpreter::UnwoundLocalsCapture::Empty => (None, None, true),
                            crate::interpreter::UnwoundLocalsCapture::Snapshot => {
                                let (locals, frame) =
                                    self.capture_unwinding_traceback_frame(tb_lineno);
                                (locals, frame, false)
                            }
                        }
                    }
                } else {
                    let (locals, frame) = self.capture_unwinding_traceback_frame(tb_lineno);
                    (locals, frame, false)
                };
                let view = if !has_frame_cache {
                    let v = self.vm_frame_views.pop();
                    debug_assert!(
                        v.as_ref().is_none_or(|view| view.gen_frame().is_none()),
                        "generator frame views must use the direct hot-path pop"
                    );
                    v
                } else {
                    self.detach_vm_frame_view()
                };
                // A loop-bearing callee ran on its own iterator slots (#3377):
                // drop them and hand the caller's back, so the live slots
                // always belong to the frame the unwind has reached (a
                // gen-drive boundary below may resume in it). A loop-free
                // constructor frame (#3567) parked nothing.
                if parked_iter_slots < SPECIAL_RETURN_NO_PARKED_ITER_SLOTS {
                    self.vm_tramp_unpark_iter_slots(
                        parked_iter_slots,
                        st.iters,
                        st.iter_next_cache,
                    );
                }
                Value::truncate_values(&mut self.tramp_arena, *st.tramp_active_base);
                *st.tramp_active_base = saved_base;
                *st.cells = saved_cells;
                if let Some(saved_env) = saved_env {
                    self.env = saved_env;
                }
                // The rest of the caller's dispatch state, so that a handler
                // covering its call instruction can resume right here (#3571).
                *st.regs = saved_regs;
                *st.code_ptr = saved_code_ptr;
                *st.num_locals = saved_num_locals;
                *st.pc = saved_pc;
                let call_pc = saved_pc.wrapping_sub(1);
                // Release the callee's recursion-depth slot before that handler
                // materializes the exception, as a native return would have.
                unsafe { depth_guard.leave_with(st.call_depth_cell) };
                if self.vm_frame_caches.is_some() {
                    self.finish_pop_vm_frame_view();
                }
                // PEP 709 (#2993): list/set/dict comprehensions are inlined
                // into the enclosing frame — do not emit a
                // `<listcomp>`/`<setcomp>`/`<dictcomp>` traceback frame and
                // keep the inner PEP 657 caret anchor.
                let mut recorded_frame = false;
                if !callee_is_inlined_comp
                    && let Some(func) = view.as_ref().and_then(|v| v.function())
                {
                    // Callee's own code-object filename (#2438): a trampolined
                    // call into an imported module's function reports that
                    // module's source file, not the running script's path.
                    // SAFETY: `callee_code_ptr` is owned by `func.precompiled_code`,
                    // kept alive by `view` until `drop(view)` below.
                    let callee_code = unsafe { &*callee_code_ptr };
                    let file = callee_code.filename.clone();
                    let globals = if env_is_root {
                        pyrust_core::FrameGlobals::from_root(Rc::clone(&func.env))
                    } else {
                        pyrust_core::FrameGlobals::for_environment(&func.env)
                    };
                    pyrust_core::record_traceback_frame(pyrust_core::FrameInfo {
                        filename: file,
                        lineno: tb_lineno,
                        first_lineno: callee_code.first_lineno,
                        source_line: None,
                        funcname: self.traceback_funcname(&func.name),
                        globals: Some(globals),
                        col_span: innermost_col,
                        locals: tb_locals,
                        frame: tb_frame,
                    });
                    recorded_frame = true;
                }
                drop(view);
                // A call made from inside a `try:` (#3571): the restored
                // caller's handler catches the error at its call instruction.
                // When `!callee_is_inlined_comp` and no trace/monitoring hook
                // is armed, resolve the exception-table handler once and pass
                // `LazyPc` + `recorded_frame` so a catching caller skips eager
                // `line_at`, `col_at`, redundant table lookups, and the
                // empty-frames traceback probe (#4150, #4217).
                // SAFETY: `code_ptr` was just restored to the caller's live
                // `FnCode`.
                let caller_code: &crate::bytecode::FnCode = unsafe { &**st.code_ptr };
                let caller_table_handler = if caller_code.has_exc_handlers {
                    caller_code
                        .exc_table
                        .get(call_pc)
                        .copied()
                        .filter(|&t| t != crate::bytecode::EXC_NO_HANDLER)
                        .map(|t| t as usize)
                } else {
                    None
                };
                let trace_or_monitor = self.vm_hooks_flags & (VM_HOOK_TRACE | VM_HOOK_MONITOR) != 0;
                if !callee_is_inlined_comp
                    && !trace_or_monitor
                    && let Some(h) = caller_table_handler
                {
                    match self.handle_vm_error_known_table_handler(
                        err,
                        h,
                        st.exc_ctx_frame_base,
                        st.exc_saved_active_frame_base,
                        &caller_code.exc_table,
                        crate::interpreter::introspection::CatchLocation::LazyPc {
                            code: caller_code,
                            pc: call_pc as u32,
                        },
                        recorded_frame,
                    ) {
                        Ok(h) => return UnwindOutcome::Resume(h),
                        Err(e2) => {
                            err = e2;
                            line = caller_code.line_at(call_pc);
                            innermost_col = caller_code.col_at(call_pc);
                        }
                    }
                } else {
                    let caller_call_line = caller_code.line_at(call_pc);
                    let caller_call_col = caller_code.col_at(call_pc);
                    if callee_is_inlined_comp {
                        innermost_col = innermost_col.or(caller_call_col);
                        if line == 0 {
                            line = caller_call_line;
                        }
                    } else {
                        innermost_col = caller_call_col;
                        line = caller_call_line;
                        if trace_or_monitor {
                            pyrust_core::set_current_vm_col_span(innermost_col);
                            if self.vm_hooks_flags & VM_HOOK_TRACE != 0 {
                                self.cold.raise_context_attached = None;
                                if let Err(trace_err) =
                                    self.vm_hook_exception(&err, caller_call_line)
                                {
                                    err = trace_err;
                                }
                            }
                            if self.vm_hooks_flags & VM_HOOK_MONITOR != 0 {
                                err = self.vm_monitor_raise(
                                    caller_code,
                                    call_pc,
                                    err,
                                    caller_table_handler,
                                );
                            }
                        }
                    }
                    if let Some(h) = caller_table_handler {
                        pyrust_core::set_current_vm_col_span(innermost_col);
                        match self.handle_vm_error_known_table_handler(
                            err,
                            h,
                            st.exc_ctx_frame_base,
                            st.exc_saved_active_frame_base,
                            &caller_code.exc_table,
                            crate::interpreter::introspection::CatchLocation::Resolved {
                                lineno: line,
                            },
                            recorded_frame,
                        ) {
                            Ok(h) => return UnwindOutcome::Resume(h),
                            Err(e2) => err = e2,
                        }
                    }
                }
            }
            if self.gen_drive_stack.len() <= st.gen_base {
                break;
            }
            if skip_first_unwind_hook {
                skip_first_unwind_hook = false;
            } else if self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS != 0 {
                // SAFETY: `*st.code_ptr` borrows the unwinding driven
                // generator's live immutable `FnCode` while its view is still
                // on top of `self.vm_frame_views`.
                let gen_code = unsafe { &**st.code_ptr };
                if let Err(hook_err) =
                    self.vm_hook_function_return(gen_code, FrameExitKind::Unwind(&err))
                {
                    err = hook_err;
                }
            }
            let mut gd = self.gen_drive_stack.pop().unwrap();
            // The error escaped the generator body: finalize it.
            gd.gframe.done = true;
            gd.gframe.fast_resumable.set(0);
            let tb_lineno = if line == 0 { None } else { Some(line) };
            let (tb_locals, tb_frame) = self.capture_unwinding_traceback_frame(tb_lineno);
            if self.vm_frame_views.pop().is_some() {
                // Generator's own code-object filename (#2438): a generator from
                // an imported module reports that module's source file.
                let file = gd.gframe.code.filename.clone();
                pyrust_core::record_traceback_frame(pyrust_core::FrameInfo {
                    filename: file,
                    lineno: tb_lineno,
                    first_lineno: gd.gframe.code.first_lineno,
                    source_line: None,
                    funcname: gd.gframe.fn_name.clone(),
                    globals: Some(pyrust_core::FrameGlobals::for_environment(
                        &gd.gframe.function.env,
                    )),
                    // PEP 657 (#2904): `innermost_col` now holds the anchor of the
                    // instruction that propagated the error inside the generator
                    // body — either the raising instruction itself (body raised
                    // directly, e.g. `yield 1/0`) or the body's call site carried
                    // forward by the trampoline loop above (`yield f()`).  The
                    // gen-drive frame used to hardcode `None` and stayed caret-free.
                    col_span: innermost_col,
                    locals: tb_locals,
                    frame: tb_frame,
                });
            }
            // Restore the consumer frame.
            let foriter_pc = gd.saved_pc.wrapping_sub(1);
            *st.regs = gd.saved_regs;
            *st.cells = gd.saved_cells;
            *st.code_ptr = gd.saved_code_ptr;
            *st.num_locals = gd.saved_num_locals;
            if let Some(saved_env) = gd.saved_env {
                self.env = saved_env;
            }
            if gd.gframe.code.num_iters != 0 {
                // Hand the consumer's `iters` back and drop any loop iterators
                // left active in the unwinding generator body (#4133).
                *st.iters = std::mem::take(&mut gd.gframe.iters);
                if gd.parked_iter_cache != NO_PARKED_ITER_CACHE {
                    Self::vm_gen_drive_unpark_iter_cache(gd.parked_iter_cache, st.iter_next_cache);
                } else if !st.iter_next_cache.is_empty() {
                    st.iter_next_cache.clear();
                }
            }
            debug_assert!(st.exc_handlers.is_empty());
            *st.tramp_active_base = gd.saved_base;
            let boxed: Box<dyn std::any::Any> = gd.gframe;
            *gd.state_rc.borrow_mut() = boxed;
            unsafe { gd._depth_guard.leave_with(st.call_depth_cell) };
            // PEP 479: a `StopIteration` escaping a generator body becomes
            // `RuntimeError` in the *consumer's* env.
            err = self.pep479_wrap_stop_iteration(err);
            // Re-raise at the consumer's `ForIter` instruction.
            let ccode: &crate::bytecode::FnCode = unsafe { &**st.code_ptr };
            line = ccode.line_at(foriter_pc);
            // PEP 657: from here on the error belongs to the *consumer*, raised at
            // its `ForIter` — so that instruction's anchor is the consumer's caret.
            // Publish it *before* dispatching, because a handler that catches here
            // snapshots `get_current_vm_col_span()` into the deferred traceback's
            // `catch_col_span` (`introspection::tracebacks`) while dispatching; the
            // generator body's own span is still standing otherwise and gets
            // painted onto the consumer's `for _ in g():` line when the caught
            // exception is later re-raised or chained (#2904 review).  It is also
            // the innermost caret for the frames unwound on the next outer-loop
            // iteration when the error escapes the consumer too (#2443).  `ForIter`
            // carries no span of its own, so this normally clears the anchor —
            // matching CPython, which leaves the `for` frame caret-free.
            innermost_col = ccode.col_at(foriter_pc);
            pyrust_core::set_current_vm_col_span(innermost_col);
            if self.vm_hooks_flags & VM_HOOK_TRACE != 0 {
                self.cold.raise_context_attached = None;
                if let Err(trace_err) = self.vm_hook_exception(&err, line) {
                    err = trace_err;
                }
            }
            if self.vm_hooks_flags & VM_HOOK_MONITOR != 0 {
                let handler = Self::vm_local_handler(ccode, st.exc_handlers, foriter_pc);
                err = self.vm_monitor_raise(ccode, foriter_pc, err, handler);
            }
            match self.handle_vm_error(
                err,
                st.exc_handlers,
                st.exc_ctx_frame_base,
                st.exc_saved_active_frame_base,
                &ccode.exc_table,
                foriter_pc,
                crate::interpreter::introspection::CatchLocation::Resolved { lineno: line },
            ) {
                Ok(h) => {
                    return UnwindOutcome::Resume(h);
                }
                Err(e2) => {
                    err = e2;
                    continue;
                }
            }
        }
        pyrust_core::set_current_vm_line(line);
        // PEP 657 stage 2 (#2443): publish the call-site anchor of the frame that
        // natively entered this trampoline (computed as the last `caller_call_col`
        // carried into `innermost_col`) so the native caller's `FrameInfo` — built
        // by `calls` (function frame) or `program_execution` (module frame) from
        // `get_current_vm_col_span()` — also claims its caret, not just the
        // trampolined frames recorded above.
        pyrust_core::set_current_vm_col_span(innermost_col);
        UnwindOutcome::Escape(err)
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_vm_error(
        &mut self,
        e: PyError,
        exc_handlers: &mut ExcHandlersBuf,
        exc_ctx_frame_base: usize,
        exc_saved_active_frame_base: usize,
        // Zero-cost exception table (CPython 3.11 model).  When non-empty it is
        // the source of truth: `exc_table[raise_pc]` gives the handler PC for an
        // exception raised at `raise_pc`, and the dynamic `exc_handlers` stack is
        // unused.  When empty (non-optimized bytecode) the VM falls back to the
        // dynamic stack.
        exc_table: &[u32],
        raise_pc: usize,
        // Catch-site source location (eagerly resolved or lazy raise PC) used
        // to populate the outermost traceback node's `tb_lineno` / caret span
        // when materialized (#2170, #4150).
        catch_loc: crate::interpreter::introspection::CatchLocation<'_>,
    ) -> std::result::Result<usize, PyError> {
        // The note a `raise` in this frame left for this very catch (#3827).
        // Consumed whether or not a handler here catches the error.
        let raise_site_context = self.cold.raise_context_attached.take();
        let h = if exc_table.is_empty() {
            // Fallback: dynamic SetupExcept/PopExcept handler stack.
            match exc_handlers.pop() {
                Some(h) => h,
                None => return Err(self.escape_with_implicit_context(e)),
            }
        } else {
            // Zero-cost table lookup.  `EXC_NO_HANDLER` ⇒ no handler covers this
            // pc ⇒ the exception propagates to the caller frame.
            match exc_table.get(raise_pc).copied() {
                Some(t) if t != crate::bytecode::EXC_NO_HANDLER => t as usize,
                _ => return Err(self.escape_with_implicit_context(e)),
            }
        };
        let exc_val = if matches!(e.kind(), pyrust_core::PyErrorKind::Raised(_)) {
            let pyrust_core::PyErrorKind::Raised(value) = e.into_kind() else {
                unreachable!()
            };
            value
        } else {
            self.materialize_pyerror(e)?
        };
        // An explicit `raise` caught right here already attached the context
        // at this depth; an error raised natively gets it now.
        if !self.handled_exc_stack.is_empty() {
            self.attach_catch_site_context(&exc_val, raise_site_context);
        }
        let is_bare_reraise = std::mem::take(&mut self.reraise_is_bare);
        // The captured unwind frames are reset just below, so the deferred
        // traceback built here takes them rather than cloning them (#3590).
        self.cold.catch_takes_captured_frames = true;
        self.cold.catch_parked_frames = false;
        self.record_caught_exception_traceback_loc(&exc_val, catch_loc, is_bare_reraise);
        let parked_catch_frames = std::mem::take(&mut self.cold.catch_parked_frames);
        // Issue #2583: now that this exception is caught and its `__traceback__`
        // snapshot has been cloned out of the captured-frame thread-local, clear
        // the snapshot so a *new* exception raised inside this handler body
        // starts capturing from an empty frame list.  Without this reset the
        // second exception's unwind frames prepend onto the first exception's
        // stale frames, merging both tracebacks into one (the bug).  The first
        // exception's frames are already preserved in its deferred
        // `__traceback__`, so nothing is lost.  Explicit re-raises do their own
        // snapshot bookkeeping (`reset_captured_frames_if_reraise`) at the raise
        // site and are unaffected.
        //
        // A deferred traceback built above consumed the flag and *took* the
        // frames, which already left the snapshot empty (#3827); only a catch
        // that kept the exception's existing chain still has to clear it.
        if std::mem::take(&mut self.cold.catch_takes_captured_frames) {
            pyrust_core::reset_captured_error_frames();
        }
        // The handler region is covered by the handlers enclosing this `try`:
        // the table entry at the handler's own pc, or what remains on the
        // dynamic stack once `h` was popped.
        let covering_handler = if exc_table.is_empty() {
            exc_handlers
                .last()
                .map_or(crate::bytecode::EXC_NO_HANDLER, |&outer| outer as u32)
        } else {
            exc_table
                .get(h)
                .copied()
                .unwrap_or(crate::bytecode::EXC_NO_HANDLER)
        };
        self.install_caught_exception_state(
            exc_val,
            h,
            covering_handler,
            exc_ctx_frame_base,
            exc_saved_active_frame_base,
            parked_catch_frames,
        );
        Ok(h)
    }

    /// Streamlined [`Self::handle_vm_error`] for trampolined unwinds whose
    /// caller exception-table handler `h` was already resolved (#4217): skips
    /// redundant `exc_table` lookup, unwraps `PyErrorKind::Raised` inline, and
    /// forwards `has_captured_frames` to skip the empty-frames probe when an
    /// unwound frame was just recorded.
    #[allow(clippy::too_many_arguments)]
    #[inline]
    fn handle_vm_error_known_table_handler(
        &mut self,
        e: PyError,
        h: usize,
        exc_ctx_frame_base: usize,
        exc_saved_active_frame_base: usize,
        exc_table: &[u32],
        catch_loc: crate::interpreter::introspection::CatchLocation<'_>,
        has_captured_frames: bool,
    ) -> std::result::Result<usize, PyError> {
        let raise_site_context = self.cold.raise_context_attached.take();
        let exc_val = if matches!(e.kind(), pyrust_core::PyErrorKind::Raised(_)) {
            let pyrust_core::PyErrorKind::Raised(value) = e.into_kind() else {
                unreachable!()
            };
            value
        } else {
            self.materialize_pyerror(e)?
        };
        if !self.handled_exc_stack.is_empty() {
            self.attach_catch_site_context(&exc_val, raise_site_context);
        }
        let is_bare_reraise = std::mem::take(&mut self.reraise_is_bare);
        self.cold.catch_takes_captured_frames = true;
        self.cold.catch_parked_frames = false;
        self.record_caught_exception_traceback_loc_hinted(
            &exc_val,
            catch_loc,
            is_bare_reraise,
            has_captured_frames,
        );
        let parked_catch_frames = std::mem::take(&mut self.cold.catch_parked_frames);
        if std::mem::take(&mut self.cold.catch_takes_captured_frames) {
            pyrust_core::reset_captured_error_frames();
        }
        let covering_handler = exc_table
            .get(h)
            .copied()
            .unwrap_or(crate::bytecode::EXC_NO_HANDLER);
        self.install_caught_exception_state(
            exc_val,
            h,
            covering_handler,
            exc_ctx_frame_base,
            exc_saved_active_frame_base,
            parked_catch_frames,
        );
        Ok(h)
    }

    /// Direct in-frame `KeyError` catch for an exception-table handler `h`
    /// with no active trace/monitoring hooks and no escaped comprehension span:
    /// materializes `KeyError(key)` directly (skipping `materialize_pyerror`'s
    /// full dispatch and redundant `exc_table` lookup), re-arms the frame's
    /// parked lazy-PC traceback placeholder in place via
    /// `try_rearm_fresh_catch_traceback`, and installs handler state.
    #[allow(clippy::too_many_arguments)]
    #[inline]
    fn handle_vm_key_error_inframe(
        &mut self,
        key: Value,
        h: usize,
        exc_table: &[u32],
        exc_ctx_frame_base: usize,
        exc_saved_active_frame_base: usize,
        catch_loc: crate::interpreter::introspection::CatchLocation<'_>,
    ) -> usize {
        let raise_site_context = self.cold.raise_context_attached.take();
        self.reraise_is_bare = false;
        self.cold.reraised_with_traceback = None;
        let class = crate::interpreter::lookup_key_error_class();
        let exc_val = if crate::interpreter::is_builtin_exc_chain_unmodified(&class) {
            let (exception, pending) =
                crate::interpreter::instantiate_base_layout_exception_returning_pending(
                    class,
                    std::slice::from_ref(&key),
                );
            if pending {
                self.arm_gc_hook();
            }
            exception
        } else {
            crate::interpreter::instantiate_exception_with_arg(class, key)
        };
        if !self.handled_exc_stack.is_empty() {
            self.attach_catch_site_context(&exc_val, raise_site_context);
        }
        self.cold.catch_takes_captured_frames = true;
        self.cold.catch_parked_frames = false;
        let tb = match self.try_rearm_fresh_catch_traceback(catch_loc) {
            Some(tb) => tb,
            None => {
                let tb = self.build_deferred_traceback_loc(catch_loc);
                if std::mem::take(&mut self.cold.catch_takes_captured_frames) {
                    pyrust_core::reset_captured_error_frames();
                }
                tb
            }
        };
        if let Some(instance) = exc_val.as_py_instance_rc() {
            let mut borrow = instance.borrow_mut();
            if let Some(slot) = borrow.attrs.get_slot_mut("__traceback__") {
                *slot = tb;
            } else {
                borrow.attrs.insert_slot("__traceback__", tb);
            }
        }
        self.handle_vm_raised_inframe(
            exc_val,
            h,
            exc_table,
            exc_ctx_frame_base,
            exc_saved_active_frame_base,
        );
        h
    }

    /// Install an already-prepared in-frame caught exception on the handler
    /// stacks for an exception-table catch at `h` (#4150), sharing the exact
    /// region-pop and active-exception bookkeeping with [`Self::handle_vm_error`].
    #[inline]
    fn handle_vm_raised_inframe(
        &mut self,
        exc_val: Value,
        h: usize,
        exc_table: &[u32],
        exc_ctx_frame_base: usize,
        exc_saved_active_frame_base: usize,
    ) {
        let parked_catch_frames = std::mem::take(&mut self.cold.catch_parked_frames);
        let covering_handler = exc_table
            .get(h)
            .copied()
            .unwrap_or(crate::bytecode::EXC_NO_HANDLER);
        self.install_caught_exception_state(
            exc_val,
            h,
            covering_handler,
            exc_ctx_frame_base,
            exc_saved_active_frame_base,
            parked_catch_frames,
        );
    }

    /// Pop any escaped `except`/`finally` regions covered by `h` (#3713) and
    /// push `exc_val` as the active handled exception for handler `h`.
    #[inline]
    fn install_caught_exception_state(
        &mut self,
        exc_val: Value,
        h: usize,
        covering_handler: u32,
        exc_ctx_frame_base: usize,
        exc_saved_active_frame_base: usize,
        parked_catch_frames: bool,
    ) {
        // Leave every `except` / `finally` region of this frame the exception
        // escaped from (#3713).  Such a region's state names `h` as its
        // covering handler: states are nested like the regions, and the
        // innermost handler covering a raise inside a region is the one
        // covering the region itself, unless a `try` nested inside the region
        // is the one catching.  This is the cleanup CPython's exception table
        // runs (`POP_EXCEPT`) before an exception propagates out of a handler
        // body; without it the stale inner exception would be restored as
        // `sys.exception()` once the catching handler exits.
        let handler_tag = h as u32;
        while self.exc_saved_active.len() > exc_saved_active_frame_base
            && self
                .exc_saved_active
                .last()
                .is_some_and(|state| state.covering_handler == handler_tag)
        {
            self.vm_pop_exc_state(exc_ctx_frame_base, exc_saved_active_frame_base);
        }
        // EndExcept / RaiseReRaise restore what was active before this
        // handler caught the exception: the enclosing handler's exception, or
        // the frame's entry state.
        let prev_active = self.active_exception.replace(exc_val.clone());
        self.handled_exc_stack.push(exc_val);
        self.exc_saved_active.push(ExcSavedState {
            prev_active,
            covering_handler,
            parked_catch_frames,
        });
    }
}

/// How one native run of a generator frame ([`Interpreter::run_generator_frame`])
/// ended, short of an error.
enum GenRunExit {
    /// The frame suspended at a yield that left the VM, with this value.
    Yielded(Value),
    /// The frame returned this value; it is now done.
    Returned(Value),
}

/// Installs a [`CollectSink`](crate::interpreter::CollectSink) for one VM
/// entry and restores the previous sink when dropped (#3914), whether the
/// entry returns, yields, raises, or unwinds from a panic, so the sink never
/// outlives the item buffer or `sum()` accumulator (#4073) it points at. A
/// drain nested inside the drained body (a `list(other)` or `sum(other)`
/// there) gets its own scope and hands the outer sink back.
///
/// The scope holds the interpreter's `&mut` for its lifetime and derefs to
/// it, so the VM entry runs through the scope.
struct CollectSinkScope<'a> {
    interp: &'a mut Interpreter,
    previous: Option<crate::interpreter::CollectSink>,
}

impl<'a> CollectSinkScope<'a> {
    fn enter(interp: &'a mut Interpreter, sink: crate::interpreter::CollectSink) -> Self {
        let previous = interp.cold.collect_sink.replace(sink);
        Self { interp, previous }
    }
}

impl std::ops::Deref for CollectSinkScope<'_> {
    type Target = Interpreter;

    fn deref(&self) -> &Interpreter {
        self.interp
    }
}

impl std::ops::DerefMut for CollectSinkScope<'_> {
    fn deref_mut(&mut self) -> &mut Interpreter {
        self.interp
    }
}

impl Drop for CollectSinkScope<'_> {
    fn drop(&mut self) {
        self.interp.cold.collect_sink = self.previous;
    }
}

/// The fields `Interpreter::vm_try_enter_gen_drive_impl` writes one by one
/// into a reserved `gen_drive_stack` slot (#4028, #4133). This exhaustive
/// pattern stops compiling when a `GenDriveFrame` field is added or renamed,
/// so that write list cannot silently leave one uninitialized.
#[allow(dead_code)]
fn gen_drive_frame_fields(frame: GenDriveFrame) {
    let GenDriveFrame {
        _depth_guard,
        state_rc: _,
        gframe: _,
        saved_regs: _,
        saved_cells: _,
        saved_pc: _,
        exit_pc: _,
        call_default: _,
        dst: _,
        saved_base: _,
        saved_code_ptr: _,
        saved_num_locals: _,
        saved_env: _,
        parked_iter_cache: _,
        tramp_floor: _,
    } = frame;
}
