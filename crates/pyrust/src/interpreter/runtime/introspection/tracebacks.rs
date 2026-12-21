// Thread-local justification:
// (a) Why `gil_local!`: holds the `!Send` interned `Rc<str>` key for the
//     `"__traceback__"` native slot and a `Cell<u16>` index hint so
//     `reset_captured_frames_if_reraise` probes the slot by pointer identity
//     without scanning or growing `Interpreter` / `VmFrameView` (#4122).
// (b) Multi-interpreter / multi-threaded impact: Python threads of one GIL
//     group share the interned key allocation and hint (the hint is always
//     verified by `Rc::ptr_eq` inside `get_slot_hinted`); independent
//     interpreters on other OS threads own their own key and hint.
pyrust_core::gil_local! {
    static TRACEBACK_SLOT_LOOKUP: (Rc<str>, std::cell::Cell<u16>) = (
        pyrust_core::intern_attr_key("__traceback__"),
        std::cell::Cell::new(1),
    );
}

/// Where the catching frame's raising instruction sits for deferred traceback
/// recording (#4150).
///
/// On hook-free VM catches, passing `LazyPc` lets the deferred placeholder
/// store `raise_pc` directly and defer `code.line_at(pc)` / `code.col_at(pc)`
/// until `e.__traceback__` is actually materialized (skipping line-table
/// searches, column-table searches, and `CURRENT_VM_COL_SPAN` TLS traffic on
/// the common caught-and-discarded path).
#[derive(Clone, Copy)]
pub(crate) enum CatchLocation<'a> {
    /// Eagerly resolved 1-based line number; `CURRENT_VM_COL_SPAN` holds the
    /// matching PEP 657 caret span.
    Resolved { lineno: u32 },
    /// Unresolved raise PC inside `code`; resolved lazily on materialization
    /// when the catching frame retains `code` by `Rc` (`UserFunction`), or
    /// resolved directly from `code` otherwise without touching
    /// `CURRENT_VM_COL_SPAN`.
    LazyPc {
        code: &'a crate::bytecode::FnCode,
        pc: u32,
    },
}

impl CatchLocation<'_> {
    /// Resolve `(lineno, col_span)` eagerly when the state cannot defer via
    /// `catch_raise_pc`.
    #[inline]
    fn resolve_eager(self) -> (i64, Option<(u32, u32, u32, u32)>) {
        match self {
            Self::Resolved { lineno } => {
                (i64::from(lineno), pyrust_core::get_current_vm_col_span())
            }
            Self::LazyPc { code, pc } => (
                i64::from(code.line_at(pc as usize)),
                code.col_at(pc as usize),
            ),
        }
    }
}

impl Interpreter {
    /// Build traceback nodes from captured frames only (no synthetic catch
    /// frame), prepended onto `tail`.  Used both by `build_traceback_from_snapshot`
    /// and by PEP 479 when transferring a generator's unwound frames onto the
    /// escaping `StopIteration` / `StopAsyncIteration` cause (issue #2993).
    pub(crate) fn build_traceback_nodes_from_frames(
        &self,
        captured: &[pyrust_core::FrameInfo],
        tail: Value,
    ) -> Value {
        let mut node = tail;
        // Innermost-last: walk the captured frames from the END (innermost)
        // toward the front (outermost callee).
        for fi in captured.iter().rev() {
            let lineno = fi.lineno.map(|n| n as i64).unwrap_or(0);
            let frame = if let Some(cached_frame) = fi.frame.clone() {
                cached_frame
            } else {
                // Carry the frame's own source filename into `f_code.co_filename`
                // (#2438): a reconstructed traceback frame for an imported module's
                // function must report that module's file, not `<unknown>`.
                let co = code_obj::code_with_loc(
                    fi.funcname.to_string(),
                    0,
                    Vec::new(),
                    fi.filename.to_string(),
                    i64::from(fi.first_lineno),
                );
                // Each captured frame owns the root namespace in which that frame
                // executed.  In particular, an imported callee must not inherit the
                // globals of the frame that happened to catch its exception.
                //
                // A module-scope node keeps CPython's `tb_frame.f_locals is
                // f_globals` identity (issue #2926).  Unwound function, generator,
                // and class frames carry the locals snapshot captured at unwind
                // time (issue #3029).
                // Lazily captured unwound-frame locals (#3590) become their
                // dict here.
                let frame_locals = || {
                    fi.locals.as_ref().map_or_else(
                        || Value::dict(Default::default()),
                        resolve_unwound_frame_locals,
                    )
                };
                let (globals, locals) = match fi.globals.as_ref() {
                    Some(owner) if fi.funcname.as_ref() == "<module>" => (
                        self.globals_for_environment(owner.environment()),
                        self.frame_locals_for_module_environment(owner.environment()),
                    ),
                    Some(owner) => (
                        self.globals_for_environment(owner.environment()),
                        frame_locals(),
                    ),
                    None => (Value::dict(Default::default()), frame_locals()),
                };
                let builtins = frame_builtins_for_globals(&globals);
                frame_obj::frame(co, lineno, Value::none(), globals, locals, builtins, 0)
            };
            // Carry the captured frame's PEP 657 caret anchor onto the node so a
            // re-raised / chained exception renders the same carets (#2411).
            node = tb_obj::traceback_node_with_col(frame, node, lineno, -1, fi.col_span);
        }
        node
    }

    /// Build the Python-visible traceback chain from captured frame metadata
    /// plus the catching frame.
    fn build_traceback_from_snapshot(
        &mut self,
        captured: &[pyrust_core::FrameInfo],
        catch: TracebackCatchFrame<'_>,
        tail: Value,
    ) -> Value {
        let catch_code = catch.code.build_code_object(self);
        // Build the chain from innermost (tb_next == None) outward, so the
        // outermost node is returned last and links to the rest via tb_next.
        //
        // `tail` is the already-materialised chain that this snapshot's frames
        // are *prepended* onto (issue #2367): when an exception that already
        // carries a traceback is re-raised, CPython prepends the re-raising
        // frame(s) and links the new innermost node's `tb_next` to the old
        // chain — which stays as the tail, same objects (identity contract).
        // For a fresh catch the tail is `None`.
        let node = self.build_traceback_nodes_from_frames(captured, tail);

        // Finally, the catching frame as the outermost node.
        // If the catching activation is still live on `vm_frame_views`, reuse
        // its live frame object so `e.__traceback__.tb_frame is sys._getframe()`
        // holds and `f_locals` reflects live updates inside `except` (issue #3029).
        let frame_lineno = catch
            .extra_same_frame_locs
            .last()
            .map_or(catch.lineno, |&(lineno, _, _)| lineno);
        let catch_frame = if let Some((view_index, token)) = catch.live_view
            && self.frame_cache_matches_token(*view_index, token)
        {
            self.build_frame_object_at_view(*view_index, frame_lineno)
        } else {
            let catch_env = catch.globals.environment();
            let catch_globals = self.globals_for_environment(catch_env);
            let catch_locals = if matches!(catch.code, TracebackCatchCodeSnapshot::Module { .. }) {
                self.frame_locals_for_module_environment(catch_env)
            } else {
                catch
                    .locals
                    .resolved()
                    .unwrap_or_else(|| Value::dict(Default::default()))
            };
            let catch_builtins = frame_builtins_for_globals(&catch_globals);
            frame_obj::frame(
                catch_code,
                frame_lineno,
                Value::none(),
                catch_globals,
                catch_locals,
                catch_builtins,
                0,
            )
        };
        if catch.extra_same_frame_locs.is_empty() {
            return tb_obj::traceback_node_with_col(
                catch_frame,
                node,
                catch.lineno,
                -1,
                catch.col_span,
            );
        }
        let mut node = tb_obj::traceback_node_with_col(
            catch_frame.clone(),
            node,
            catch.lineno,
            -1,
            catch.col_span,
        );
        // Expand run-length same-frame `raise e` prepends (#4225) in
        // chronological order so the most recent prepend sits at the head,
        // each node is a distinct `traceback` object, and all nodes share
        // `catch_frame`.
        for &(lineno, col_span, count) in catch.extra_same_frame_locs {
            for _ in 0..count {
                node = tb_obj::traceback_node_with_col(
                    catch_frame.clone(),
                    node,
                    lineno,
                    -1,
                    col_span,
                );
            }
        }
        node
    }

    /// Build a *deferred* traceback placeholder for an exception being caught.
    ///
    /// Instead of eagerly materialising the (expensive) `traceback` object
    /// chain — which builds a full `code` object for the catching frame plus
    /// a `frame` and two dicts per node, none of which the overwhelming
    /// majority of `try/except` blocks ever read — this captures only the
    /// cheap snapshot the build needs (the `FrameInfo` list, the catching
    /// frame's `UserFunction` `Rc`, and the catch line) and returns a
    /// lightweight placeholder value.
    ///
    /// The first read of `e.__traceback__` materialises the real chain via
    /// [`Self::materialize_deferred_traceback`] and replaces the placeholder, so
    /// the Python-visible behaviour is identical to the eager build (issue
    /// #2351).
    pub(crate) fn build_deferred_traceback(&mut self, catch_lineno: i64) -> Value {
        self.build_deferred_traceback_with_tail_impl(
            CatchLocation::Resolved {
                lineno: catch_lineno.max(0) as u32,
            },
            Value::none(),
            false,
        )
    }

    pub(crate) fn build_deferred_traceback_loc(&mut self, catch_loc: CatchLocation<'_>) -> Value {
        self.build_deferred_traceback_with_tail_impl(catch_loc, Value::none(), false)
    }

    /// Like [`Self::build_deferred_traceback_loc`] but the materialised chain
    /// will be *prepended* onto `tail` (issue #2367).  `tail` is the existing
    /// traceback carried by a re-raised exception — either a real `traceback`
    /// chain or a still-deferred placeholder; it is materialised at read time
    /// so the new innermost node's `tb_next` is a real node with stable
    /// identity, matching CPython's prepend-and-reuse-tail behaviour.
    pub(crate) fn build_deferred_traceback_with_tail_loc(
        &mut self,
        catch_loc: CatchLocation<'_>,
        tail: Value,
    ) -> Value {
        self.build_deferred_traceback_with_tail_impl(catch_loc, tail, false)
    }

    /// Like [`Self::build_deferred_traceback_with_tail_loc`] but for a **bare**
    /// `raise` (issue #2405).  A bare re-raise re-raises the active exception
    /// *without* adding a traceback node for the re-raising frame itself —
    /// CPython keeps the carried chain and only prepends the genuinely-outer
    /// frames the exception unwinds through *after* the re-raise.  The
    /// re-raising frame is the innermost of the freshly-captured unwind frames
    /// (`captured.last()`, recorded first as the error propagated out), so it
    /// is dropped here; the remaining outer frames prepend onto `tail`.
    pub(crate) fn build_deferred_traceback_with_tail_drop_innermost_loc(
        &mut self,
        catch_loc: CatchLocation<'_>,
        tail: Value,
    ) -> Value {
        self.build_deferred_traceback_with_tail_impl(catch_loc, tail, true)
    }

    fn build_deferred_traceback_with_tail_impl(
        &mut self,
        catch_loc: CatchLocation<'_>,
        tail: Value,
        drop_innermost: bool,
    ) -> Value {
        // Only the VM's own catch (`handle_vm_error`) hands its captured
        // frames over; every other caller builds from a copy.
        let vm_catch = std::mem::take(&mut self.cold.catch_takes_captured_frames);
        let mut captured = if vm_catch {
            pyrust_core::take_captured_error_frames().unwrap_or_default()
        } else {
            pyrust_core::clone_captured_error_frames()
        };
        // Bare re-raise (#2405): the innermost captured frame is the re-raising
        // frame itself, which CPython does not give its own traceback node.
        if drop_innermost && !captured.is_empty() {
            captured.pop();
        }
        // Skip any PEP 709 inlined comprehension helper view (`<listcomp>` /
        // `<setcomp>` / `<dictcomp>`) so an internal `SetupExcept` inside an
        // async comprehension (`async for`) attributes the catch node to the
        // enclosing real frame instead of `<listcomp>` (issues #2993, #3029).
        let catch_view_index = match catch_loc {
            CatchLocation::LazyPc { code, .. } if !code.is_inlined_comp => {
                let top = self.vm_frame_views.len().checked_sub(1);
                debug_assert!(
                    top.is_none_or(|idx| !is_inlined_comprehension_view(&self.vm_frame_views[idx]))
                );
                top
            }
            _ => self.visible_view_index_for_depth(0),
        };
        // A parked placeholder may list unwound frames only where the
        // handler's `END_EXCEPT` will release them (issue #3828): a VM catch
        // in the innermost frame, which is where that handler runs.
        let may_park_frames = vm_catch
            && catch_view_index.is_some_and(|index| index + 1 == self.vm_frame_views.len());
        if (captured.is_empty() || may_park_frames)
            && tail.is_none()
            && let Some(view_index) = catch_view_index
        {
            let has_frames = !captured.is_empty();
            if let Some(placeholder) =
                self.rearm_parked_catch_placeholder(view_index, catch_loc, &mut captured)
            {
                if has_frames {
                    self.cold.catch_parked_frames = true;
                }
                // `captured` now holds what the placeholder listed before, the
                // frames of an exception that is gone.
                if captured.capacity() != 0 {
                    pyrust_core::recycle_captured_error_frames(captured);
                }
                return placeholder;
            }
        }
        let (catch_code, catch_globals) = {
            let last_view = catch_view_index.and_then(|idx| self.vm_frame_views.get(idx));
            let catch_func = last_view.and_then(|view| view.function().cloned());
            // Issue #2445: a generator body has no `UserFunction`; recover the
            // generator's `(funcname, filename)` so the catching frame is attributed
            // to the generator instead of `<module>`.  Issue #2471: the view stores
            // only a pointer to the live `GeneratorFrame`; read the name/filename
            // lazily here on the cold traceback-build path.
            //
            // SAFETY: `gen_frame` is non-null only while the generator frame is on
            // the call stack (pushed/popped in lock-step with the view in
            // `resume_generator_with_exc` / `vm_enter_gen_drive`).  This builder runs
            // synchronously on that same stack while the frame is suspended, so the
            // pointee is alive and no `&mut GeneratorFrame` to it is live.
            let catch_gen_frame = if catch_func.is_none() {
                last_view.and_then(|view| view.gen_frame().map(|p| unsafe { p.as_ref() }))
            } else {
                None
            };
            let catch_gen_info = catch_gen_frame
                .map(|gframe| (gframe.fn_name.clone(), gframe.code.filename.clone()));
            let catch_class_info = if catch_func.is_none() && catch_gen_frame.is_none() {
                last_view
                    .filter(|view| view.kind() == FrameKind::Class)
                    .and_then(|view| class_frame_identity(self, view))
            } else {
                None
            };
            // Capture the namespace owner now, while the catching frame is live.
            // Imported-module execution uses a child Interpreter that may be dropped
            // before `e.__traceback__` is first read, so consulting `self.env` during
            // later materialisation would both select the wrong namespace and fail
            // to keep a failed import's globals alive.
            let catch_env = catch_func
                .as_ref()
                .map(|func| &func.env)
                .or_else(|| catch_gen_frame.map(|gframe| &gframe.function.env))
                .or_else(|| last_view.and_then(|view| view.env()))
                .unwrap_or(&self.env);
            let catch_globals = pyrust_core::FrameGlobals::for_environment(catch_env);
            let catch_code = match (catch_func, catch_gen_info, catch_class_info) {
                (Some(function), _, _) => TracebackCatchCodeSnapshot::Function(function),
                (None, Some((funcname, filename)), _) => {
                    TracebackCatchCodeSnapshot::Generator { funcname, filename }
                }
                (None, None, Some((class_name, filename))) => TracebackCatchCodeSnapshot::Class {
                    class_name,
                    filename,
                },
                (None, None, None) => TracebackCatchCodeSnapshot::Module {
                    // Materialization may happen through another Interpreter after
                    // an imported child has been dropped. Retain this frame's own
                    // `co_filename` (including nested `exec`/`eval` frames, G13,
                    // #4049) and compiled `FnCode` (for `dis` on module tracebacks,
                    // #4270) instead of consulting the later materializer.
                    filename: last_view
                        .and_then(|view| view.script_filename())
                        .cloned()
                        .or_else(|| self.cold.script_filename.clone())
                        .unwrap_or_else(|| std::sync::Arc::from("<unknown>")),
                    code: last_view.and_then(|view| view.script_code().cloned()),
                },
            };
            (catch_code, catch_globals)
        };
        let (catch_locals, catch_live_view) = match catch_view_index {
            Some(view_index) => {
                let (locals, token) = self.capture_catching_frame_locals_and_token(view_index);
                (locals, Some((view_index, token)))
            }
            None => (CatchFrameLocals::Module, None),
        };
        let (catch_lineno, catch_col_span, catch_raise_pc) = match catch_loc {
            CatchLocation::LazyPc { code, pc }
                if matches!(
                    &catch_code,
                    TracebackCatchCodeSnapshot::Function(func)
                        if func
                            .precompiled_code
                            .as_deref()
                            .is_some_and(|any| std::ptr::addr_eq(any, code))
                ) =>
            {
                (0, None, Some(pc))
            }
            loc => {
                let (lineno, col_span) = loc.resolve_eager();
                (lineno, col_span, None)
            }
        };
        let state = DeferredTracebackState {
            frames: captured,
            catch_code,
            catch_lineno,
            catch_globals,
            catch_locals,
            catch_live_view,
            catch_col_span,
            catch_raise_pc,
            extra_same_frame_pcs: Vec::new(),
            tail,
        };
        match catch_view_index {
            Some(view_index) if state.parkable(may_park_frames) => {
                self.deferred_traceback_placeholder(view_index, state)
            }
            _ => Value::builtin_object(DEFERRED_TRACEBACK_OPS, Box::new(state)),
        }
    }

    /// Wrap `state` in a deferred-traceback placeholder for the activation at
    /// `view_index`, reusing the placeholder that activation parked when no
    /// exception refers to it any more (issue #3426).
    ///
    /// A placeholder is never Python-visible — every read of
    /// `__traceback__` materialises it first — so handing the same object to
    /// one caught exception after another is unobservable, and a loop that
    /// raises and catches in one frame stops allocating a placeholder per
    /// iteration.  The caller guarantees `state` is
    /// [parkable](DeferredTracebackState::parkable): it retains only what the
    /// catching activation already owns, plus any unwound frames, which the
    /// handler's `END_EXCEPT` releases (issue #3828).
    fn deferred_traceback_placeholder(
        &mut self,
        view_index: usize,
        state: DeferredTracebackState,
    ) -> Value {
        let lists_frames = !state.frames.is_empty();
        let (spare, handle) = with_frame_cache(self, view_index, |cache| {
            cache.map_or((None, None), |cache| {
                (
                    cache.spare_deferred_traceback.clone(),
                    cache.spare_deferred_traceback_state,
                )
            })
        });
        // Two handles — the activation's and the clone just taken — mean the
        // exception that last used the placeholder has released it.
        let mut state = Some(state);
        let mut replaced = None;
        if let Some(spare) = &spare
            && spare.refcount() == 2
            && let Some(mut slot) = borrow_deferred_traceback_state_mut(spare, handle.as_ref())
        {
            replaced = state
                .take()
                .map(|state| std::mem::replace(&mut *slot, state));
        }
        // `fresh` is the handle of a newly built placeholder, still to be parked.
        let (placeholder, fresh) = match (state, spare) {
            (None, Some(spare)) => (spare, None),
            (state, _) => {
                let state = state.expect("the state is consumed only by reusing the spare");
                let (placeholder, handle) = ParkedTracebackHandle::new_placeholder(state);
                (placeholder, Some(handle))
            }
        };
        let (parked_in_cache, unparked) = with_frame_cache_mut(self, view_index, |slot| {
            let Some(cache) = slot.as_deref_mut() else {
                return (false, None);
            };
            cache.spare_lists_frames.set(lists_frames);
            let old =
                fresh.and_then(|handle| cache.park_deferred_traceback(placeholder.clone(), handle));
            (true, old)
        });
        if lists_frames && parked_in_cache {
            self.cold.catch_parked_frames = true;
        }
        // What the previous exception left goes once no borrow is held.
        drop(replaced);
        drop(unparked);
        placeholder
    }

    /// Release what the catching activation's parked placeholder still lists
    /// once the handler that caught its exception is done (`END_EXCEPT`,
    /// issue #3828).
    ///
    /// A catch by the VM parks its placeholder even when that lists the
    /// frames the exception unwound through, so an exception that escapes a
    /// function and is caught in a loop reuses one placeholder instead of
    /// allocating and freeing one per catch.  Those frames can hold the
    /// callees' locals, which must not outlive the exception: if the
    /// exception is gone the frames are dropped now, and if it is still
    /// alive the placeholder stops being parked and goes with it.
    ///
    /// Out of line: `END_EXCEPT` runs inside the shared cold-op dispatcher,
    /// whose every opcode would pay for this body's inlined code.
    #[inline(never)]
    pub(crate) fn release_parked_catch_frames(&mut self) {
        let Some(view_index) = self.vm_frame_views.len().checked_sub(1) else {
            return;
        };
        if with_frame_cache(self, view_index, |cache| {
            cache.is_some_and(|cache| cache.spare_lists_frames.get())
        }) {
            self.release_parked_catch_frames_slow(view_index);
        }
    }

    #[cold]
    #[inline(never)]
    fn release_parked_catch_frames_slow(&mut self, view_index: usize) {
        let (frames, unparked) = with_frame_cache_mut(self, view_index, |slot| {
            let Some(cache) = slot.as_deref_mut() else {
                return (Vec::new(), None);
            };
            cache.spare_lists_frames.set(false);
            let Some(spare) = cache.spare_deferred_traceback.as_ref() else {
                return (Vec::new(), None);
            };
            if spare.refcount() == 1
                && let Some(mut state) = borrow_deferred_traceback_state_mut(
                    spare,
                    cache.spare_deferred_traceback_state.as_ref(),
                )
            {
                return (std::mem::take(&mut state.frames), None);
            }
            (Vec::new(), cache.unpark_deferred_traceback())
        });
        // Dropped with no borrow held: the frames may own the last
        // reference to arbitrary objects.
        drop(unparked);
        if frames.capacity() != 0 {
            pyrust_core::recycle_captured_error_frames(frames);
        }
    }

    /// Fast in-place re-arm of the catching activation's idle parked
    /// placeholder for a fresh in-frame catch with no captured unwind frames
    /// (#4150).
    ///
    /// Called while the caller holds `instance.borrow_mut()` on the caught
    /// exception, so this helper guarantees **zero** drops of user objects or
    /// `FrameInfo` entries: it succeeds only when `CAPTURED_ERROR_FRAMES` is
    /// empty and the parked placeholder's `state.frames` is already empty.
    /// Otherwise it leaves `CAPTURED_ERROR_FRAMES` and
    /// `self.cold.catch_takes_captured_frames` intact and returns `None` so
    /// the caller falls through to the general builder outside the borrow.
    pub(crate) fn try_rearm_fresh_catch_traceback(
        &mut self,
        catch_loc: CatchLocation<'_>,
    ) -> Option<Value> {
        if !self.cold.catch_takes_captured_frames {
            return None;
        }
        if let Some(frames) = pyrust_core::take_captured_error_frames() {
            if !frames.is_empty() {
                pyrust_core::restore_captured_error_frames(Some(frames));
                return None;
            }
            if frames.capacity() != 0 {
                pyrust_core::recycle_captured_error_frames(frames);
            }
        }
        let view_index = match catch_loc {
            CatchLocation::LazyPc { code, .. } if !code.is_inlined_comp => {
                let top = self.vm_frame_views.len().checked_sub(1)?;
                debug_assert!(!is_inlined_comprehension_view(&self.vm_frame_views[top]));
                top
            }
            _ => self.visible_view_index_for_depth(0)?,
        };
        let placeholder = self.rearm_parked_catch_placeholder_empty(view_index, catch_loc)?;
        self.cold.catch_takes_captured_frames = false;
        Some(placeholder)
    }

    /// Shared core for [`Self::try_rearm_fresh_catch_traceback`]: re-arms the
    /// parked placeholder at `view_index` only when both the incoming unwind
    /// frame list and `state.frames` are empty (zero swaps, zero drops).
    fn rearm_parked_catch_placeholder_empty(
        &self,
        view_index: usize,
        catch_loc: CatchLocation<'_>,
    ) -> Option<Value> {
        let view = self.vm_frame_views.get(view_index)?;
        if view.gen_frame().is_some() {
            return None;
        }
        let catch_function = match view.kind() {
            FrameKind::Function => Some(view.function()?),
            FrameKind::Script => None,
            FrameKind::Class => return None,
        };
        let script_env = view.env().unwrap_or(&self.env);
        with_frame_cache(self, view_index, |cache| {
            let cache = cache?;
            let spare = cache.spare_deferred_traceback.as_ref()?;
            if spare.refcount() != 1 {
                return None;
            }
            let mut slot = borrow_deferred_traceback_state_mut(
                spare,
                cache.spare_deferred_traceback_state.as_ref(),
            )?;
            let state = &mut *slot;
            if !state.frames.is_empty() || !state.extra_same_frame_pcs.is_empty() {
                return None;
            }
            let same_activation = state
                .catch_live_view
                .as_ref()
                .is_some_and(|(index, token)| {
                    *index == view_index
                        && std::ptr::eq(token.as_ptr(), Rc::as_ptr(&cache.live_token))
                });
            if !same_activation || !state.tail.is_none() {
                return None;
            }
            let can_defer_pc = match (catch_function, &state.catch_code, &state.catch_locals) {
                (
                    Some(function),
                    TracebackCatchCodeSnapshot::Function(parked),
                    CatchFrameLocals::Pending(pending),
                ) => {
                    let has_locals_mapping = cache.persistent_function_locals.is_some()
                        || cache
                            .function_locals
                            .as_ref()
                            .is_some_and(|locals| locals.strong_count() > 0);
                    if !(Rc::ptr_eq(function, parked)
                        && !has_locals_mapping
                        && pending.get().is_none()
                        && cache
                            .pending_catch_locals
                            .as_ref()
                            .is_some_and(|current| Rc::ptr_eq(current, pending)))
                    {
                        return None;
                    }
                    matches!(
                        catch_loc,
                        CatchLocation::LazyPc { code, .. }
                            if parked
                                .precompiled_code
                                .as_deref()
                                .is_some_and(|any| std::ptr::addr_eq(any, code))
                    )
                }
                (
                    None,
                    TracebackCatchCodeSnapshot::Module { filename, code },
                    CatchFrameLocals::Module,
                ) => {
                    let script_filename = view
                        .script_filename()
                        .or(self.cold.script_filename.as_ref());
                    if !(Rc::ptr_eq(state.catch_globals.environment(), script_env)
                        && code.as_ref().map(Rc::as_ptr) == view.script_code().map(Rc::as_ptr)
                        && script_filename.map_or(filename.as_ref() == "<unknown>", |current| {
                            std::sync::Arc::ptr_eq(current, filename) || current == filename
                        }))
                    {
                        return None;
                    }
                    false
                }
                _ => return None,
            };
            if can_defer_pc && let CatchLocation::LazyPc { pc, .. } = catch_loc {
                state.catch_raise_pc = Some(pc);
            } else {
                let (lineno, col_span) = catch_loc.resolve_eager();
                state.catch_lineno = lineno;
                state.catch_col_span = col_span;
                state.catch_raise_pc = None;
            }
            drop(slot);
            Some(spare.clone())
        })
    }

    /// Hand the catching activation at `view_index` its idle parked
    /// placeholder again, re-pointed at `catch_loc` and the unwound `frames`,
    /// when that placeholder already describes this catch in every other field
    /// (issues #3827, #3828, #4150).
    ///
    /// The caller has established that the catch carries no tail, and that
    /// its unwound frames, if any, may be parked.  A parked placeholder was
    /// built by this very activation (its liveness token is the activation's
    /// own) for a catch that retained nothing else, and the catching frame's
    /// function, namespace and pending-locals cell do not change during an
    /// activation, so the state [`Self::build_deferred_traceback`] would
    /// assemble differs from the parked one only in the line, the caret and
    /// the frames.  Rewriting those fields in place spares rebuilding the
    /// snapshot and dropping the old one on every catch of a `try` /
    /// `except` loop.  On success `frames` is left holding whatever the
    /// placeholder listed before; returns `None`, having changed nothing,
    /// whenever any of that is not provably so.
    fn rearm_parked_catch_placeholder(
        &self,
        view_index: usize,
        catch_loc: CatchLocation<'_>,
        frames: &mut Vec<pyrust_core::FrameInfo>,
    ) -> Option<Value> {
        let view = self.vm_frame_views.get(view_index)?;
        if view.gen_frame().is_some() {
            return None;
        }
        let catch_function = match view.kind() {
            FrameKind::Function => Some(view.function()?),
            FrameKind::Script => None,
            FrameKind::Class => return None,
        };
        let script_env = view.env().unwrap_or(&self.env);
        with_frame_cache(self, view_index, |cache| {
            let cache = cache?;
            let spare = cache.spare_deferred_traceback.as_ref()?;
            // The activation is the only owner: no exception refers to it.
            if spare.refcount() != 1 {
                return None;
            }
            // Through the parked typed handle: no value decode, no downcast
            // (issue #4099).
            let mut slot = borrow_deferred_traceback_state_mut(
                spare,
                cache.spare_deferred_traceback_state.as_ref(),
            )?;
            let state = &mut *slot;
            if !state.extra_same_frame_pcs.is_empty() {
                return None;
            }
            let same_activation = state
                .catch_live_view
                .as_ref()
                .is_some_and(|(index, token)| {
                    *index == view_index
                        && std::ptr::eq(token.as_ptr(), Rc::as_ptr(&cache.live_token))
                });
            if !same_activation || !state.tail.is_none() {
                return None;
            }
            let can_defer_pc = match (catch_function, &state.catch_code, &state.catch_locals) {
                (
                    Some(function),
                    TracebackCatchCodeSnapshot::Function(parked),
                    CatchFrameLocals::Pending(pending),
                ) => {
                    // A locals mapping exposed since parking makes the catch
                    // snapshot it instead of waiting on the shared cell.
                    let has_locals_mapping = cache.persistent_function_locals.is_some()
                        || cache
                            .function_locals
                            .as_ref()
                            .is_some_and(|locals| locals.strong_count() > 0);
                    if !(Rc::ptr_eq(function, parked)
                        && !has_locals_mapping
                        && pending.get().is_none()
                        && cache
                            .pending_catch_locals
                            .as_ref()
                            .is_some_and(|current| Rc::ptr_eq(current, pending)))
                    {
                        return None;
                    }
                    matches!(
                        catch_loc,
                        CatchLocation::LazyPc { code, .. }
                            if parked
                                .precompiled_code
                                .as_deref()
                                .is_some_and(|any| std::ptr::addr_eq(any, code))
                    )
                }
                (
                    None,
                    TracebackCatchCodeSnapshot::Module { filename, code },
                    CatchFrameLocals::Module,
                ) => {
                    let script_filename = view
                        .script_filename()
                        .or(self.cold.script_filename.as_ref());
                    if !(Rc::ptr_eq(state.catch_globals.environment(), script_env)
                        && code.as_ref().map(Rc::as_ptr) == view.script_code().map(Rc::as_ptr)
                        && script_filename.map_or(filename.as_ref() == "<unknown>", |current| {
                            std::sync::Arc::ptr_eq(current, filename) || current == filename
                        }))
                    {
                        return None;
                    }
                    false
                }
                _ => return None,
            };
            if can_defer_pc && let CatchLocation::LazyPc { pc, .. } = catch_loc {
                state.catch_raise_pc = Some(pc);
            } else {
                let (lineno, col_span) = catch_loc.resolve_eager();
                state.catch_lineno = lineno;
                state.catch_col_span = col_span;
                state.catch_raise_pc = None;
            }
            if !frames.is_empty() || !state.frames.is_empty() {
                std::mem::swap(&mut state.frames, frames);
                cache.spare_lists_frames.set(!state.frames.is_empty());
            }
            drop(slot);
            Some(spare.clone())
        })
    }

    /// Fast in-place run-length prepend on same-frame `raise e` when
    /// `existing` is an unmaterialized [`DeferredTracebackState`] owned only
    /// by `e` (or by `e` plus this activation's parked spare placeholder,
    /// #4225).
    ///
    /// Called while the caller holds `instance.borrow_mut()` on the raised
    /// exception, so this helper guarantees zero drops of user objects or
    /// `DeferredTracebackState`: when `existing` is also parked in
    /// `cache.spare_deferred_traceback` (`refcount == 2`), it detaches the
    /// parked handle BEFORE mutating in place, dropping only the duplicate
    /// handle (`refcount 2 -> 1`) so unrelated later catches in the same frame
    /// can never overwrite `e.__traceback__`.
    pub(crate) fn try_prepend_same_frame_deferred_traceback(
        &mut self,
        existing: &Value,
        catch_loc: CatchLocation<'_>,
    ) -> bool {
        let CatchLocation::LazyPc { code, pc: raise_pc } = catch_loc else {
            return false;
        };
        if code.is_inlined_comp {
            return false;
        }
        let ValueKind::BuiltinObject {
            ops,
            state: state_cell,
        } = existing.kind()
        else {
            return false;
        };
        if !pyrust_core::builtin_ops_is::<DeferredTracebackOps>(ops) {
            return false;
        }
        let rc = existing.refcount();
        if rc != 1 && rc != 2 {
            return false;
        }
        let Some(view_index) = self.vm_frame_views.len().checked_sub(1) else {
            return false;
        };
        let Some(view) = self.vm_frame_views.get(view_index) else {
            return false;
        };
        debug_assert!(!is_inlined_comprehension_view(view));
        if view.gen_frame().is_some() || view.kind() != FrameKind::Function {
            return false;
        }
        let Some(catch_function) = view.function() else {
            return false;
        };
        let Some(cache) = self
            .vm_frame_caches
            .as_deref_mut()
            .and_then(|caches| caches.get_mut(view_index))
            .and_then(Option::as_deref_mut)
        else {
            return false;
        };
        let is_spare = rc == 2;
        if is_spare
            && !cache
                .spare_deferred_traceback
                .as_ref()
                .is_some_and(|spare| spare.is_identical_to(existing))
        {
            return false;
        }
        let unparked = {
            let Ok(mut state_borrow) = state_cell.try_borrow_mut() else {
                return false;
            };
            let Some(st) = state_borrow.downcast_mut::<DeferredTracebackState>() else {
                return false;
            };
            if !st.frames.is_empty() {
                return false;
            }
            let same_activation = st.catch_live_view.as_ref().is_some_and(|(index, token)| {
                *index == view_index && std::ptr::eq(token.as_ptr(), Rc::as_ptr(&cache.live_token))
            });
            if !same_activation {
                return false;
            }
            let same_code = matches!(
                &st.catch_code,
                TracebackCatchCodeSnapshot::Function(parked)
                    if Rc::ptr_eq(catch_function, parked)
                        && parked
                            .precompiled_code
                            .as_deref()
                            .is_some_and(|any| std::ptr::addr_eq(any, code))
            );
            if !same_code {
                return false;
            }
            // Detach the activation's parked spare handle BEFORE mutating so
            // later unrelated catches in this frame never overwrite `e`.
            let unparked = if is_spare {
                cache.spare_lists_frames.set(false);
                cache.unpark_deferred_traceback()
            } else {
                None
            };
            if let Some((last_pc, count)) = st.extra_same_frame_pcs.last_mut()
                && *last_pc == raise_pc
                && *count < u32::MAX
            {
                *count += 1;
            } else {
                st.extra_same_frame_pcs.push((raise_pc, 1));
            }
            unparked
        };
        // `existing` retains the other reference (`rc == 2 -> 1`), so dropping
        // `unparked` here never drops `DeferredTracebackState` or user objects.
        drop(unparked);
        true
    }

    /// If `value` is a deferred-traceback placeholder, materialise it into a real
    /// traceback object chain; otherwise return `None`.  Used by every read site
    /// that may observe an exception's `__traceback__` slot.
    pub(crate) fn materialize_deferred_traceback(&mut self, value: &Value) -> Option<Value> {
        let ValueKind::BuiltinObject { ops, state } = value.kind() else {
            return None;
        };
        if !pyrust_core::builtin_ops_is::<DeferredTracebackOps>(ops) {
            return None;
        }
        // Clone out the snapshot fields, then drop the borrow before recursing
        // into the tail (which may itself be a deferred placeholder sharing no
        // lock, but keeping the borrow narrow is cleaner).
        let (
            frames,
            catch_code,
            catch_lineno,
            catch_col_span,
            extra_same_frame_locs,
            catch_globals,
            catch_locals,
            catch_live_view,
            tail,
        ) = {
            let borrow = state.borrow();
            let s = borrow.downcast_ref::<DeferredTracebackState>()?;
            let fn_code = if let TracebackCatchCodeSnapshot::Function(func) = &s.catch_code {
                func.precompiled_code
                    .as_deref()
                    .and_then(|code_any| code_any.downcast_ref::<crate::bytecode::FnCode>())
            } else {
                None
            };
            let (catch_lineno, catch_col_span) = if let Some(raise_pc) = s.catch_raise_pc
                && let Some(fn_code) = fn_code
            {
                (
                    i64::from(fn_code.line_at(raise_pc as usize)),
                    fn_code.col_at(raise_pc as usize),
                )
            } else {
                (s.catch_lineno, s.catch_col_span)
            };
            let extra_same_frame_locs: Vec<ExtraSameFrameLoc> = if s.extra_same_frame_pcs.is_empty()
            {
                Vec::new()
            } else if let Some(fn_code) = fn_code {
                s.extra_same_frame_pcs
                    .iter()
                    .map(|&(pc, count)| {
                        (
                            i64::from(fn_code.line_at(pc as usize)),
                            fn_code.col_at(pc as usize),
                            count,
                        )
                    })
                    .collect()
            } else {
                s.extra_same_frame_pcs
                    .iter()
                    .map(|&(_, count)| (catch_lineno, catch_col_span, count))
                    .collect()
            };
            (
                s.frames.clone(),
                s.catch_code.clone(),
                catch_lineno,
                catch_col_span,
                extra_same_frame_locs,
                s.catch_globals.clone(),
                s.catch_locals.clone(),
                s.catch_live_view.clone(),
                s.tail.clone(),
            )
        };
        // Materialise the carried tail first (issue #2367) so the prepended
        // frames link to a real chain with stable identity.  A `None` tail (the
        // common fresh-catch case) materialises to itself.
        let tail = self.materialize_deferred_traceback(&tail).unwrap_or(tail);
        Some(self.build_traceback_from_snapshot(
            &frames,
            TracebackCatchFrame {
                code: &catch_code,
                lineno: catch_lineno,
                col_span: catch_col_span,
                extra_same_frame_locs: &extra_same_frame_locs,
                globals: &catch_globals,
                locals: &catch_locals,
                live_view: catch_live_view.as_ref(),
            },
            tail,
        ))
    }

    /// When `exc` is being re-raised by an explicit `raise e` /
    /// `raise e.with_traceback(tb)` and already carries a traceback, reset the
    /// captured unwind-frame snapshot (issue #2367).
    ///
    /// CPython keeps the carried traceback chain and *prepends* the frames the
    /// re-raise newly unwinds through.  pyrust models that by treating the
    /// carried chain as the tail at the next catch site and rebuilding the
    /// prefix from frames captured *after* this point — so the stale frames of
    /// the original raise must be cleared here, otherwise they would be counted
    /// twice (once in the carried tail, once in the freshly-rebuilt prefix).
    pub(crate) fn reset_captured_frames_if_reraise(&mut self, exc: &Value) {
        self.cold.reraised_with_traceback = None;
        let ValueKind::PyInstance(inst) = exc.kind() else {
            return;
        };
        // The traceback lives in C-style slot storage, independent of any
        // replacement `__dict__`.
        let has_tb = TRACEBACK_SLOT_LOOKUP.with(|(key, hint)| {
            inst.borrow()
                .attrs
                .get_slot_hinted(key, hint)
                .is_some_and(|tb| !tb.is_none())
        });
        if has_tb {
            pyrust_core::reset_captured_error_frames();
            self.cold.reraised_with_traceback = Some(Rc::downgrade(inst));
            return;
        }
        // Issue #2407: a *fresh* exception (no carried `__traceback__`) raised
        // while another exception is being handled (`handled_exc_stack` is
        // non-empty — the same condition that drives implicit-context chaining
        // in `attach_implicit_context`) must start from an empty unwind-frame
        // snapshot.  Otherwise the stale frames captured while the *handled*
        // exception unwound to this catch site would prepend onto the new
        // exception's traceback, producing a spurious trailing frame (the
        // `f`-frame of the in-flight exception) in both the Python-visible
        // `__traceback__` chain and the uncaught stderr formatter.  The new
        // exception's own unwind frames are recorded *after* this point as it
        // propagates out, so resetting here loses nothing.
        if !self.handled_exc_stack.is_empty() {
            pyrust_core::reset_captured_error_frames();
        }
    }

    /// True when `value` is a deferred-traceback placeholder (not yet
    /// materialised).
    pub(crate) fn is_deferred_traceback(value: &Value) -> bool {
        matches!(
            value.kind(),
            ValueKind::BuiltinObject { ops, .. }
                if pyrust_core::builtin_ops_is::<DeferredTracebackOps>(ops)
        )
    }

    /// Compute the `__traceback__` value to store for an exception being caught
    /// at `catch_lineno`, given whatever the exception's `__traceback__` slot
    /// currently holds (`existing`).
    ///
    /// Three cases (issue #2367):
    ///  * `existing` is `None` — a *fresh* exception; build a deferred chain
    ///    from the captured unwind frames (the hot path).
    ///  * `existing` already represents the chain *this same frame* built (the
    ///    `with`/`__exit__` same-frame identity case from issue #2359/#2366):
    ///    return `None` so the caller keeps the existing object unchanged.
    ///  * `existing` holds a carried/re-raised chain from another frame: build a
    ///    new deferred chain whose materialised frames are *prepended* onto the
    ///    existing chain, so CPython's "prepend the re-raising frame, keep the
    ///    old tail" behaviour is reproduced.
    ///
    /// `is_bare_reraise` is set when the in-flight exception reached this catch
    /// via a *bare* `raise` (issue #2405): bare re-raise keeps the carried chain
    /// and prepends only the genuinely-outer frames the exception unwound
    /// through after the re-raise, never adding a node for the re-raising frame
    /// itself (CPython's `raise` semantics).
    ///
    /// Returns `Some(new_value)` to store, or `None` to leave the slot untouched.
    pub(crate) fn caught_traceback_value_loc(
        &mut self,
        existing: &Value,
        catch_loc: CatchLocation<'_>,
        is_bare_reraise: bool,
        reraise_carries_traceback: bool,
    ) -> Option<Value> {
        // Fresh exception (slot still the pre-initialised `None`): plain build,
        // except when a bare `raise` re-raised a freshly-synthesised `except*`
        // wrapper/combined group (`ExceptionGroup('', ...)`).  In the same
        // frame (`captured == 0`) CPython leaves `__traceback__` as `None`;
        // across a function boundary (`captured > 0`) CPython drops the
        // re-raising function's own frame and records only outer callers (#2993).
        if existing.is_none() {
            if is_bare_reraise {
                if pyrust_core::captured_error_frames_len() == 0 {
                    return None;
                }
                return Some(self.build_deferred_traceback_with_tail_drop_innermost_loc(
                    catch_loc,
                    Value::none(),
                ));
            }
            return Some(self.build_deferred_traceback_loc(catch_loc));
        }
        // Slot already carries a chain (real traceback or deferred placeholder).
        let is_real = pyrust_builtins::traceback::is_traceback(existing);
        let is_deferred = Self::is_deferred_traceback(existing);
        if !is_real && !is_deferred {
            // Some non-traceback value (shouldn't normally happen, but be safe):
            // overwrite with a fresh build, matching the historical behaviour.
            return Some(self.build_deferred_traceback_loc(catch_loc));
        }
        // Bare `raise` carrying a chain (issue #2405).  The bare re-raise reset
        // the captured-frame snapshot at the raise site (`reset_captured_frames`
        // in `RaiseReRaise`), so the captured frames now hold *only* the frames
        // the exception unwound through *after* the re-raise.  CPython keeps the
        // carried chain unchanged and prepends those outer frames — never adding
        // a node for the re-raising frame itself.
        //  * Caught in the *same* frame (no unwind): nothing was captured — keep
        //    the carried chain exactly (this also preserves the `with`/`__exit__`
        //    same-frame identity contract from #2359/#2366, which re-raises via
        //    the bare form).
        //  * Propagated to an outer frame: prepend the captured frames minus the
        //    innermost (the re-raising frame's own node) onto the carried chain.
        if is_bare_reraise {
            if pyrust_core::captured_error_frames_len() == 0 {
                return None;
            }
            return Some(self.build_deferred_traceback_with_tail_drop_innermost_loc(
                catch_loc,
                existing.clone(),
            ));
        }
        // Same-frame identity (issue #2359/#2366): a *materialised* chain whose
        // length matches the frames captured for *this* catch was built in this
        // very frame; keep it so the object an inner `with`/`except` saw is
        // identical to the one this `except` reads.  Re-deferring or prepending
        // would mint a distinct head and break that contract.
        //
        // An explicit `raise e` of an exception that already carried a chain
        // is never that case: CPython adds a node for the raising frame even
        // when the exception is caught again right there, so a carried chain
        // that merely happens to have the matching length must still get the
        // prepend below.
        if is_real
            && !reraise_carries_traceback
            && pyrust_builtins::traceback::chain_len(existing)
                == pyrust_core::captured_error_frames_len() + 1
        {
            return None;
        }
        // Explicit `raise e` / `raise e.with_traceback(...)` carried / re-raised
        // across a frame boundary: prepend the new frames onto the existing
        // chain, keeping the old chain as the tail (issue #2367).
        Some(self.build_deferred_traceback_with_tail_loc(catch_loc, existing.clone()))
    }

    /// Derive the uncaught-exception traceback's *inner* frame list (everything
    /// below the `<module>` frame) from `exc`'s prepended `__traceback__` chain
    /// (issue #2404).
    ///
    /// The stderr formatter normally rebuilds its frame list from the captured
    /// unwind-frame snapshot, but after #2367/#2403 a re-raised exception's
    /// `__traceback__` chain is the authoritative, Python-visible carried frame
    /// list — the snapshot was reset at the re-raise site and so diverges.  When
    /// `exc` carries a `__traceback__` chain, the printed list is:
    ///
    ///   `snapshot_prefix` (the frames the exception unwound through *after* the
    ///   re-raise, captured fresh) ++ the carried `__traceback__` chain.
    ///
    /// This replays at the top level the prepend a hypothetical module-scope
    /// `except` would have done — the re-raise's finalising catch never runs for
    /// an uncaught exception, so the chain itself lacks the re-raise frame's
    /// node; the snapshot supplies it.  `is_bare` drops the innermost snapshot
    /// frame (the bare re-raise's own line gets no node — #2405), mirroring
    /// `caught_traceback_value`.
    ///
    /// Returns `None` for a raw `PyError` variant or a never-caught exception
    /// (`__traceback__` still `None`), so those keep the snapshot path unchanged.
    ///
    /// `filename` is the script path (the tb nodes carry no per-frame filename —
    /// a single-file program shares one); `src` is the script source for
    /// source-line lookup; `snapshot` is the freshly-captured unwind frames
    /// (outermost-first).  The chain is already ordered outermost-first.
    pub(crate) fn uncaught_inner_frames_from_tb(
        &mut self,
        exc: &Value,
        filename: &std::sync::Arc<str>,
        src: &str,
        snapshot: &[pyrust_core::FrameInfo],
        is_bare: bool,
    ) -> Option<Vec<pyrust_core::FrameInfo>> {
        let ValueKind::PyInstance(inst) = exc.kind() else {
            return None;
        };
        // The traceback lives in C-style slot storage, independent of any
        // replacement `__dict__`.
        let stored = inst.borrow().attrs.get_cloned_or_slot("__traceback__");
        let stored = stored.filter(|tb| !tb.is_none())?;
        // Materialise the deferred placeholder if needed (cold uncaught path).
        let tb = self
            .materialize_deferred_traceback(&stored)
            .unwrap_or(stored);
        let nodes = pyrust_builtins::traceback::walk_frames_with_loc(&tb);
        if nodes.is_empty() {
            return None;
        }
        let mut frames: Vec<pyrust_core::FrameInfo> =
            Vec::with_capacity(snapshot.len() + nodes.len());
        // Prefix: the frames the exception unwound through after the re-raise.
        // For a bare re-raise the innermost (the re-raise's own frame) gets no
        // node, mirroring the catch-site `drop_innermost`.
        let prefix_end = if is_bare && !snapshot.is_empty() {
            snapshot.len() - 1
        } else {
            snapshot.len()
        };
        for fi in &snapshot[..prefix_end] {
            // Preserve each frame's own filename (e.g. `<frozen asyncio>` or an
            // imported module path — #2993) and resolve its source line against
            // that filename rather than substituting the user script's path/text.
            let source_line = fi.source_line.clone().or_else(|| {
                resolve_frame_source_line(&fi.filename, fi.lineno, filename.as_ref(), src)
            });
            frames.push(pyrust_core::FrameInfo {
                filename: fi.filename.clone(),
                lineno: fi.lineno,
                first_lineno: fi.first_lineno,
                source_line,
                funcname: fi.funcname.clone(),
                // This list is for stderr formatting only; Python-visible frame
                // objects already live in the materialised traceback.
                globals: None,
                col_span: fi.col_span,
                locals: None,
                frame: None,
            });
        }
        // The carried chain (outermost-first), each node carrying its own
        // `co_filename` (#2993) and PEP 657 caret anchor (#2411).
        for (node_filename, funcname, lineno, col_span) in nodes {
            let lineno = if lineno > 0 {
                Some(lineno as u32)
            } else {
                None
            };
            let source_line =
                resolve_frame_source_line(&node_filename, lineno, filename.as_ref(), src);
            frames.push(pyrust_core::FrameInfo {
                filename: std::sync::Arc::from(node_filename),
                lineno,
                first_lineno: 0,
                source_line,
                funcname: std::sync::Arc::from(&funcname[..]),
                globals: None,
                col_span,
                locals: None,
                frame: None,
            });
        }
        Some(frames)
    }
}

/// Resolved `(lineno, col_span, count)` run for an in-place same-frame prepend (#4225).
type ExtraSameFrameLoc = (i64, Option<(u32, u32, u32, u32)>, u32);

/// Everything needed to materialise the outermost catching-frame node.
///
/// Keeping this as one semantic input prevents the traceback builder from
/// accumulating an unrelated positional parameter for every new frame detail.
struct TracebackCatchFrame<'a> {
    code: &'a TracebackCatchCodeSnapshot,
    lineno: i64,
    /// PEP 657 caret anchor of the catching frame's raising instruction.
    col_span: Option<(u32, u32, u32, u32)>,
    /// Chronologically appended run-length `(lineno, col_span, count)` entries
    /// from in-place same-frame `raise e` prepends (#4225).
    extra_same_frame_locs: &'a [ExtraSameFrameLoc],
    globals: &'a pyrust_core::FrameGlobals,
    locals: &'a CatchFrameLocals,
    live_view: Option<&'a (usize, std::rc::Weak<()>)>,
}

/// The catching frame's `f_locals` mapping as a deferred traceback holds it.
///
/// It is consulted only when the traceback is materialised after the catching
/// frame has gone; a frame that is still live supplies its own frame object.
#[derive(Clone)]
pub(super) enum CatchFrameLocals {
    /// Module scope: `f_locals` is the module namespace, resolved from the
    /// frame's globals when the traceback is materialised.
    Module,
    /// A mapping that already existed when the exception was caught.
    Ready(Value),
    /// A function frame whose locals had not been observed at catch time. The
    /// activation fills the shared cell when it next synchronises its locals,
    /// at the latest on frame exit (issue #3426).
    Pending(Rc<PendingCatchLocals>),
}

impl CatchFrameLocals {
    /// The mapping, if the frame has one and has supplied it.
    fn resolved(&self) -> Option<Value> {
        match self {
            Self::Module => None,
            Self::Ready(locals) => Some(locals.clone()),
            Self::Pending(pending) => pending.get().cloned(),
        }
    }
}

/// Stable identity needed to rebuild the catching frame's code object.
///
/// Function and generator frames already own their source metadata. A
/// module-scope catch snapshots its filename explicitly because deferred
/// materialization can run through a different Interpreter after import.
#[derive(Clone)]
enum TracebackCatchCodeSnapshot {
    Function(Rc<UserFunction>),
    Generator {
        funcname: std::sync::Arc<str>,
        filename: std::sync::Arc<str>,
    },
    Class {
        class_name: std::sync::Arc<str>,
        filename: std::sync::Arc<str>,
    },
    Module {
        filename: std::sync::Arc<str>,
        code: Option<Rc<crate::bytecode::FnCode>>,
    },
}

impl TracebackCatchCodeSnapshot {
    fn build_code_object(&self, interpreter: &Interpreter) -> Value {
        match self {
            Self::Function(function) => interpreter.build_code_object(function),
            Self::Generator { funcname, filename } => code_obj::code_with_loc(
                funcname.to_string(),
                0,
                Vec::new(),
                filename.to_string(),
                0,
            ),
            Self::Class {
                class_name,
                filename,
            } => code_obj::code_with_loc(
                class_name.to_string(),
                0,
                Vec::new(),
                filename.to_string(),
                0,
            ),
            Self::Module { filename, code } => {
                if let Some(fncode) = code {
                    build_synthesized_code_from_fncode(
                        "<module>".to_string(),
                        filename.to_string(),
                        fncode,
                        Some(Rc::clone(fncode) as Rc<dyn std::any::Any>),
                    )
                } else {
                    code_obj::code_with_loc(
                        "<module>".to_string(),
                        0,
                        Vec::new(),
                        filename.to_string(),
                        0,
                    )
                }
            }
        }
    }
}

/// Internal type name for the deferred-traceback placeholder.  Not user-visible
/// (every read path materialises the placeholder before it can be inspected),
/// but distinct from the real `"traceback"` type so the materialisation
/// interceptor can recognise it.
pub(crate) const DEFERRED_TRACEBACK_NAME: &str = "<deferred traceback>";
pub(crate) const DEFERRED_TRACEBACK_OPS: &DeferredTracebackOps = &DeferredTracebackOps;

/// Cheap snapshot carried by a deferred-traceback placeholder until the
/// traceback object is first read (issue #2351).
pub(crate) struct DeferredTracebackState {
    frames: Vec<pyrust_core::FrameInfo>,
    catch_code: TracebackCatchCodeSnapshot,
    catch_lineno: i64,
    /// Strong owner of the catching frame's root namespace.  Tracebacks retain
    /// frame globals even after an imported child Interpreter is dropped.
    catch_globals: pyrust_core::FrameGlobals,
    /// Catching frame's locals mapping (synced on frame exit if the exception
    /// escapes before `e.__traceback__` is read, issue #3029).
    catch_locals: CatchFrameLocals,
    /// `(view_index, live_token)` for ABA-safe reuse of the catching frame's
    /// live frame object while the frame is still on `vm_frame_views` (#3029).
    catch_live_view: Option<(usize, std::rc::Weak<()>)>,
    /// PEP 657 caret anchor of the instruction that raised in the catching frame
    /// (issue #2411), captured at catch time from `get_current_vm_col_span`.
    /// Carried so a same-frame raise (e.g. `1/0` caught then chained) keeps its
    /// fine-grained caret when the deferred chain is materialised.
    catch_col_span: Option<(u32, u32, u32, u32)>,
    /// Lazy raise PC inside a `Function` catching frame's `FnCode` (#4150).
    /// When `Some(pc)`, `materialize_deferred_traceback` derives both
    /// `catch_lineno` and `catch_col_span` from `fn_code.line_at(pc)` and
    /// `fn_code.col_at(pc)` on first read instead of computing them eagerly at
    /// catch time.
    catch_raise_pc: Option<u32>,
    /// Run-length `(raise_pc, count)` entries appended in place on repeated
    /// same-frame `raise e` catches (#4225). Empty (zero heap allocation) on
    /// fresh catches; expanded into distinct `traceback` nodes on read.
    extra_same_frame_pcs: Vec<(u32, u32)>,
    /// Existing traceback chain this snapshot's frames are prepended onto when
    /// materialised (issue #2367).  `None` for a fresh catch; a real or deferred
    /// traceback for a re-raised / carried exception.
    tail: Value,
}

impl DeferredTracebackState {
    /// Whether a placeholder in this state may be parked for reuse by its
    /// activation: it keeps nothing alive beyond the catching activation's
    /// own function and module namespace — no carried traceback and no
    /// locals mapping (a function frame's still-empty shared cell does not
    /// count) — apart from unwound frames, and those only when
    /// `may_list_frames` says the handler's `END_EXCEPT` will release them
    /// (issue #3828).
    fn parkable(&self, may_list_frames: bool) -> bool {
        (may_list_frames || self.frames.is_empty())
            && self.extra_same_frame_pcs.is_empty()
            && self.tail.is_none()
            && match &self.catch_locals {
                CatchFrameLocals::Module => true,
                CatchFrameLocals::Pending(pending) => pending.get().is_none(),
                CatchFrameLocals::Ready(_) => false,
            }
    }
}

/// A placeholder that dies still listing its unwound frames hands their
/// buffer back for the next unwind (issue #3828).
impl Drop for DeferredTracebackState {
    fn drop(&mut self) {
        if self.frames.capacity() != 0 {
            pyrust_core::recycle_captured_error_frames(std::mem::take(&mut self.frames));
        }
    }
}

/// Is the activation's parked deferred-traceback placeholder one that no
/// exception refers to any more, and whose state shares `pending`?  Such an
/// owner of the cell is not a traceback waiting for the frame's locals.
fn idle_placeholder_shares(cache: &VmFrameCache, pending: &Rc<PendingCatchLocals>) -> bool {
    let Some(spare) = cache.spare_deferred_traceback.as_ref() else {
        return false;
    };
    if spare.refcount() != 1 {
        return false;
    }
    let Some(state) =
        borrow_deferred_traceback_state(spare, cache.spare_deferred_traceback_state.as_ref())
    else {
        return false;
    };
    matches!(
        &state.catch_locals,
        CatchFrameLocals::Pending(shared) if Rc::ptr_eq(shared, pending)
    )
}

/// Where an activation's parked deferred-traceback placeholder keeps its
/// state (issue #4099), recorded in
/// [`VmFrameCache::spare_deferred_traceback_state`] when the placeholder is
/// parked.
///
/// Every catch that reuses the parked placeholder needs its
/// [`DeferredTracebackState`]. Reaching it from the placeholder value means
/// decoding the value (`Value::kind`) and downcasting the type-erased state
/// through its vtable each time. The handle remembers the state cell and
/// the state's address instead, so the reuse borrows the cell directly.
///
/// The handle is not an owner. It adds no reference count, so the
/// `refcount() == 1` test that proves no exception still holds the
/// placeholder is unchanged. It is valid only while the placeholder it was
/// taken from is alive. [`VmFrameCache::park_deferred_traceback`] and
/// [`VmFrameCache::unpark_deferred_traceback`] guarantee that by setting and
/// clearing it together with
/// [`VmFrameCache::spare_deferred_traceback`], which owns the placeholder.
#[derive(Clone, Copy)]
pub(crate) struct ParkedTracebackHandle {
    /// The placeholder's state cell, owned by its `BuiltinObject`.
    cell: std::ptr::NonNull<DeferredTracebackCell>,
    /// Where the cell's boxed `DeferredTracebackState` was when the handle
    /// was taken. Only compared with the box's current address, never
    /// dereferenced.
    state: std::ptr::NonNull<DeferredTracebackState>,
}

impl ParkedTracebackHandle {
    /// A new deferred-traceback placeholder holding `state`, plus its handle.
    ///
    /// The placeholder is the one `Value::builtin_object` would build. The
    /// handle is read off the allocations while they are created, so parking a
    /// new placeholder costs no decoding or downcast either.
    fn new_placeholder(state: DeferredTracebackState) -> (Value, Self) {
        let boxed = Box::new(state);
        let state = std::ptr::NonNull::from(&*boxed);
        // Unsizing to `Box<dyn Any>` keeps the allocation, so `state` stays the
        // boxed state's address.
        let cell: pyrust_core::BuiltinState =
            Rc::new(RefCell::new(boxed as Box<dyn std::any::Any>));
        let handle = Self {
            cell: std::ptr::NonNull::from(&*cell),
            state,
        };
        (
            Value::builtin_object_shared(DEFERRED_TRACEBACK_OPS, cell),
            handle,
        )
    }

    /// Whether this handle was taken from `placeholder`.
    fn belongs_to(&self, placeholder: &Value) -> bool {
        matches!(
            placeholder.kind(),
            ValueKind::BuiltinObject { state, .. }
                if std::ptr::eq(Rc::as_ptr(state), self.cell.as_ptr())
        )
    }
}

impl VmFrameCache {
    /// Park `placeholder` as this activation's spare deferred traceback,
    /// with `handle`, its typed handle, and return the placeholder it
    /// replaces.
    fn park_deferred_traceback(
        &mut self,
        placeholder: Value,
        handle: ParkedTracebackHandle,
    ) -> Option<Value> {
        debug_assert!(
            handle.belongs_to(&placeholder),
            "a parked traceback handle must belong to the parked placeholder"
        );
        self.spare_deferred_traceback_state = Some(handle);
        self.spare_deferred_traceback.replace(placeholder)
    }

    /// Stop parking this activation's spare deferred traceback, dropping its
    /// typed handle with it, and return the placeholder.
    fn unpark_deferred_traceback(&mut self) -> Option<Value> {
        self.spare_deferred_traceback_state = None;
        self.spare_deferred_traceback.take()
    }
}

/// The type-erased state cell of a deferred-traceback placeholder (the
/// `RefCell` inside its [`pyrust_core::BuiltinState`]).
type DeferredTracebackCell = RefCell<Box<dyn std::any::Any>>;

/// The state cell of the deferred-traceback placeholder `spare`, plus where
/// its state was when `handle` was taken. `handle`, when given, must be the
/// activation's handle for `spare` (issue #4099). Without one, the cell is
/// found by decoding `spare`.
fn deferred_traceback_cell<'a>(
    spare: &'a Value,
    handle: Option<&ParkedTracebackHandle>,
) -> Option<(
    &'a DeferredTracebackCell,
    Option<std::ptr::NonNull<DeferredTracebackState>>,
)> {
    match handle {
        Some(handle) => {
            debug_assert!(
                handle.belongs_to(spare),
                "a parked traceback handle must belong to the parked placeholder"
            );
            // SAFETY: `handle` was taken from `spare` (the frame cache sets and
            // clears them together), and `spare`'s `BuiltinObject` owns the
            // cell's allocation for at least as long as `spare` is borrowed.
            Some((unsafe { handle.cell.as_ref() }, Some(handle.state)))
        }
        None => match spare.kind() {
            ValueKind::BuiltinObject { state, .. } => Some((&**state, None)),
            _ => None,
        },
    }
}

/// Mutably borrow the state of the deferred-traceback placeholder `spare`.
/// Returns `None` when `spare` is not a placeholder or its state is already
/// borrowed. See [`deferred_traceback_cell`] for `handle`.
fn borrow_deferred_traceback_state_mut<'a>(
    spare: &'a Value,
    handle: Option<&ParkedTracebackHandle>,
) -> Option<std::cell::RefMut<'a, DeferredTracebackState>> {
    let (cell, parked_at) = deferred_traceback_cell(spare, handle)?;
    let slot = cell.try_borrow_mut().ok()?;
    std::cell::RefMut::filter_map(slot, |boxed| {
        let data: *mut dyn std::any::Any = &mut **boxed;
        if let Some(parked_at) = parked_at
            && std::ptr::addr_eq(data, parked_at.as_ptr())
        {
            // SAFETY: the box at this address held a `DeferredTracebackState`
            // when the handle was taken, and is still there: nothing replaces
            // a placeholder's box, and a replacement box could not share the
            // address of the box it replaces. The pointer comes from the live
            // `RefMut`, so the reference is unique for the borrow.
            debug_assert!(unsafe { &*data }.is::<DeferredTracebackState>());
            return Some(unsafe { &mut *data.cast::<DeferredTracebackState>() });
        }
        boxed.downcast_mut::<DeferredTracebackState>()
    })
    .ok()
}

/// Shared counterpart of [`borrow_deferred_traceback_state_mut`].
fn borrow_deferred_traceback_state<'a>(
    spare: &'a Value,
    handle: Option<&ParkedTracebackHandle>,
) -> Option<std::cell::Ref<'a, DeferredTracebackState>> {
    let (cell, parked_at) = deferred_traceback_cell(spare, handle)?;
    let slot = cell.try_borrow().ok()?;
    std::cell::Ref::filter_map(slot, |boxed| {
        let data: *const dyn std::any::Any = &**boxed;
        if let Some(parked_at) = parked_at
            && std::ptr::addr_eq(data, parked_at.as_ptr())
        {
            // SAFETY: as in `borrow_deferred_traceback_state_mut`.
            debug_assert!(unsafe { &*data }.is::<DeferredTracebackState>());
            return Some(unsafe { &*data.cast::<DeferredTracebackState>() });
        }
        boxed.downcast_ref::<DeferredTracebackState>()
    })
    .ok()
}

pub(crate) struct DeferredTracebackOps;

impl pyrust_core::BuiltinTypeOps for DeferredTracebackOps {
    fn type_name(&self) -> &'static str {
        DEFERRED_TRACEBACK_NAME
    }

    fn gc_traverse(
        &self,
        state: &pyrust_core::BuiltinState,
        visitor: &mut pyrust_core::GcVisitor<'_>,
    ) -> pyrust_core::GcTraverse {
        let Ok(borrow) = state.try_borrow() else {
            return pyrust_core::GcTraverse::Opaque;
        };
        let Some(s) = borrow.downcast_ref::<DeferredTracebackState>() else {
            return pyrust_core::GcTraverse::Opaque;
        };
        for frame in &s.frames {
            if let Some(globals) = &frame.globals {
                visitor.env(globals.environment());
            }
            if let Some(locals) = &frame.locals {
                visitor.value(locals);
            }
            if let Some(frame_obj) = &frame.frame {
                visitor.value(frame_obj);
            }
        }
        if let TracebackCatchCodeSnapshot::Function(func) = &s.catch_code {
            visitor.function(func);
        }
        visitor.env(s.catch_globals.environment());
        match &s.catch_locals {
            CatchFrameLocals::Module => {}
            CatchFrameLocals::Ready(locals) => visitor.value(locals),
            CatchFrameLocals::Pending(pending) => visitor.once_value_box(pending),
        }
        visitor.value(&s.tail);
        pyrust_core::GcTraverse::Complete
    }

    fn gc_clear(&self, state: &pyrust_core::BuiltinState) {
        let detached = {
            let Ok(mut borrow) = state.try_borrow_mut() else {
                return;
            };
            let Some(s) = borrow.downcast_mut::<DeferredTracebackState>() else {
                return;
            };
            s.catch_live_view = None;
            s.extra_same_frame_pcs.clear();
            (
                std::mem::take(&mut s.frames),
                std::mem::replace(
                    &mut s.catch_code,
                    TracebackCatchCodeSnapshot::Module {
                        filename: std::sync::Arc::from(""),
                        code: None,
                    },
                ),
                std::mem::replace(&mut s.catch_locals, CatchFrameLocals::Module),
                std::mem::replace(&mut s.tail, Value::none()),
            )
        };
        drop(detached);
    }

    fn is_internal_gc_helper(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod parked_traceback_handle_tests {
    use super::{
        CatchFrameLocals, DEFERRED_TRACEBACK_OPS, DeferredTracebackState, Interpreter,
        ParkedTracebackHandle, Rc, TracebackCatchCodeSnapshot, Value, VmFrameCache, VmFrameView,
        borrow_deferred_traceback_state, borrow_deferred_traceback_state_mut,
    };

    fn module_state(interp: &Interpreter, lineno: i64) -> DeferredTracebackState {
        DeferredTracebackState {
            frames: Vec::new(),
            catch_code: TracebackCatchCodeSnapshot::Module {
                filename: std::sync::Arc::from("<test>"),
                code: None,
            },
            catch_lineno: lineno,
            catch_globals: pyrust_core::FrameGlobals::for_environment(&interp.env),
            catch_locals: CatchFrameLocals::Module,
            catch_live_view: None,
            catch_col_span: None,
            catch_raise_pc: None,
            extra_same_frame_pcs: Vec::new(),
            tail: Value::none(),
        }
    }

    fn park(cache: &mut VmFrameCache, interp: &Interpreter, lineno: i64) -> Option<Value> {
        let (placeholder, handle) =
            ParkedTracebackHandle::new_placeholder(module_state(interp, lineno));
        cache.park_deferred_traceback(placeholder, handle)
    }

    fn empty_cache() -> VmFrameCache {
        VmFrameCache {
            object: None,
            traced_frame: None,
            trace_last_line: 0,
            trace_last_pc: 0,
            function_locals: None,
            persistent_function_locals: None,
            function_local_names: Vec::new(),
            live_token: Rc::new(()),
            pending_catch_locals: None,
            spare_deferred_traceback: None,
            spare_deferred_traceback_state: None,
            spare_lists_frames: std::cell::Cell::new(false),
            monitor: None,
        }
    }

    fn state_ptr(spare: &Value, handle: Option<&ParkedTracebackHandle>) -> *const () {
        let state = borrow_deferred_traceback_state(spare, handle).expect("placeholder state");
        std::ptr::from_ref::<DeferredTracebackState>(&state).cast()
    }

    #[test]
    fn new_placeholder_matches_a_plain_builtin_object_placeholder() {
        let interp = Interpreter::default();
        let (placeholder, handle) =
            ParkedTracebackHandle::new_placeholder(module_state(&interp, 3));
        let plain =
            Value::builtin_object(DEFERRED_TRACEBACK_OPS, Box::new(module_state(&interp, 3)));
        assert!(Interpreter::is_deferred_traceback(&placeholder));
        assert!(Interpreter::is_deferred_traceback(&plain));
        assert_eq!(placeholder.refcount(), plain.refcount());
        assert_eq!(placeholder.refcount(), 1);
        assert!(handle.belongs_to(&placeholder));
        assert!(!handle.belongs_to(&plain));
        assert_eq!(
            state_ptr(&placeholder, Some(&handle)),
            state_ptr(&placeholder, None)
        );
    }

    #[test]
    fn parked_handle_adds_no_reference_and_reaches_the_decoded_state() {
        let interp = Interpreter::default();
        let mut cache = empty_cache();
        assert!(park(&mut cache, &interp, 7).is_none());
        let spare = cache.spare_deferred_traceback.as_ref().unwrap();
        let handle = cache.spare_deferred_traceback_state.as_ref().unwrap();
        assert!(handle.belongs_to(spare));
        // The handle is not an owner: the activation is still the only one,
        // so the sole-owner test that gates reuse is unaffected.
        assert_eq!(spare.refcount(), 1);
        assert_eq!(state_ptr(spare, Some(handle)), state_ptr(spare, None));
        borrow_deferred_traceback_state_mut(spare, Some(handle))
            .unwrap()
            .catch_lineno = 9;
        assert_eq!(
            borrow_deferred_traceback_state(spare, None)
                .unwrap()
                .catch_lineno,
            9
        );
        // An exception holding the placeholder is still seen as an owner.
        let held = spare.clone();
        assert_eq!(spare.refcount(), 2);
        drop(held);
        assert_eq!(spare.refcount(), 1);
    }

    #[test]
    fn parked_handle_never_double_borrows_the_state() {
        let interp = Interpreter::default();
        let mut cache = empty_cache();
        park(&mut cache, &interp, 1);
        let spare = cache.spare_deferred_traceback.as_ref().unwrap();
        let handle = cache.spare_deferred_traceback_state.as_ref();
        let reading = borrow_deferred_traceback_state(spare, handle).unwrap();
        assert!(borrow_deferred_traceback_state_mut(spare, handle).is_none());
        assert!(borrow_deferred_traceback_state(spare, handle).is_some());
        drop(reading);
        let writing = borrow_deferred_traceback_state_mut(spare, handle).unwrap();
        assert!(borrow_deferred_traceback_state(spare, handle).is_none());
        assert!(borrow_deferred_traceback_state_mut(spare, handle).is_none());
        drop(writing);
        assert!(borrow_deferred_traceback_state_mut(spare, handle).is_some());
    }

    #[test]
    fn parked_handle_follows_the_parked_placeholder() {
        let interp = Interpreter::default();
        let mut cache = empty_cache();
        park(&mut cache, &interp, 1);
        let old = park(&mut cache, &interp, 2).unwrap();
        let spare = cache.spare_deferred_traceback.as_ref().unwrap();
        let handle = cache.spare_deferred_traceback_state.as_ref().unwrap();
        assert!(handle.belongs_to(spare));
        assert!(!handle.belongs_to(&old));
        assert!(!handle.belongs_to(&Value::none()));
        assert_eq!(
            borrow_deferred_traceback_state(spare, Some(handle))
                .unwrap()
                .catch_lineno,
            2
        );
        let taken = cache.unpark_deferred_traceback().unwrap();
        assert!(cache.spare_deferred_traceback.is_none());
        assert!(cache.spare_deferred_traceback_state.is_none());
        assert_eq!(taken.refcount(), 1);
    }

    #[test]
    fn parked_handle_keeps_hot_layouts_unchanged() {
        // The handle lives only in the boxed, cold frame cache; the hot
        // per-call frame view keeps its six-word layout (#4099).
        let word = std::mem::size_of::<usize>();
        assert_eq!(std::mem::size_of::<VmFrameView>(), 6 * word);
        assert_eq!(
            std::mem::size_of::<Option<ParkedTracebackHandle>>(),
            2 * word
        );
    }

    #[test]
    fn extra_same_frame_pcs_disables_parking() {
        let interp = Interpreter::default();
        let mut state = module_state(&interp, 10);
        assert!(state.parkable(false));
        assert!(state.parkable(true));
        state.extra_same_frame_pcs.push((42, 3));
        assert!(!state.parkable(false));
        assert!(!state.parkable(true));
    }
}
