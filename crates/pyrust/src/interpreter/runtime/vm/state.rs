/// Inline capacity for the VM's per-frame register file.
///
/// `Value` is a NaN-boxed `u64` (8 bytes), so 16 inline slots = 128 bytes of
/// register storage embedded directly in the stack frame.  Most user functions
/// have fewer than 16 locals + temporaries, so this avoids the per-call heap
/// allocation that a fresh `Vec<Value>` would require.  Functions with more
/// than 16 registers transparently spill onto the heap (same big-O as before).
pub(crate) const VM_REGS_INLINE: usize = 16;

/// Per-frame register file backing for the VM.
pub(crate) type RegsBuf = smallvec::SmallVec<[Value; VM_REGS_INLINE]>;

// Exception stacks are inline for the common shallow-handler case.
pub(crate) type ExcHandlersBuf = smallvec::SmallVec<[usize; 2]>;
pub(crate) type HandledExcBuf = smallvec::SmallVec<[Value; 2]>;

/// One handled-exception state of a frame, as recorded on
/// `Interpreter::exc_saved_active`: pushed when a handler catches an
/// exception (or by `PushExcContext`), popped when that `except` / `finally`
/// region is left.
#[derive(Clone)]
pub(crate) struct ExcSavedState {
    /// The `active_exception` to restore when this state is popped.
    pub(crate) prev_active: Option<Value>,
    /// The innermost handler of the frame (a handler pc, or
    /// [`crate::bytecode::EXC_NO_HANDLER`]) covering the region this state is
    /// live in.  An exception that leaves the region is caught by exactly that
    /// handler, which then pops this state — the cleanup CPython runs before
    /// an exception escapes an `except` body (#3713).
    pub(crate) covering_handler: u32,
    /// Set when the handler's catch parked unwound frames inside this frame's
    /// reusable deferred-traceback placeholder (issue #3828).  Checked on
    /// handler exit so same-frame catches pay nothing to release them.
    pub(crate) parked_catch_frames: bool,
}

/// Cold exception, async-generator ownership, and frame-introspection state
/// for a [`GeneratorFrame`] (issue #3162).
///
/// Allocated lazily behind `RefCell<Option<Box<GenColdState>>>` only when a
/// generator enters an exception handler, holds an active exception, runs
/// async-generator ownership tracking, or materializes a `VmFrameCache`.
/// Common happy-path yield/resume generators never allocate this struct.
#[derive(Default)]
pub(crate) struct GenColdState {
    pub(crate) exc_handlers: ExcHandlersBuf,
    /// PEP 3134 per-frame exception state snapshot, persisted across a
    /// `yield` and re-installed on resume.  Stores the slice of
    /// `Interpreter::handled_exc_stack` that belongs to *this* generator
    /// frame (entries pushed above the caller's base depth at yield time).
    /// Without this, a generator that yields while inside an
    /// `except` / `finally` body would leak its handled-exception context
    /// onto the caller's `Interpreter` between `next()` calls.
    pub(crate) handled_exc_slice: HandledExcBuf,
    /// The interpreter's `active_exception` at the moment of yield.
    /// Saved and restored alongside `handled_exc_slice` so that resume
    /// can re-establish the suspended frame's exception view without
    /// disturbing the caller's.
    pub(crate) active_exception: Option<Value>,
    /// Parallel save-stack for `active_exception` across nested `except`
    /// blocks within this generator frame.  Split off at yield time
    /// (alongside `handled_exc_slice`) and re-extended on resume.
    pub(crate) exc_saved_active_slice: Vec<ExcSavedState>,
    /// The one async-generator awaitable allowed to resume this frame while it
    /// is parked inside an inner `await`. `Some` remains occupied even after
    /// the weak pointer expires: CPython does not release running ownership
    /// when that awaitable is closed or dropped.
    pub(crate) async_gen_running_owner: Option<std::rc::Weak<GeneratorCell>>,
    /// Frame identity belongs to the generator activation, not to one resume.
    /// Kept absent until code inside the generator introspects its frame.
    pub(crate) frame_cache: Option<Box<VmFrameCache>>,
    /// CPython's `ag_hooks_inited`: the first `__anext__` / `asend` /
    /// `athrow` / `aclose` call ran the `sys.set_asyncgen_hooks` hooks
    /// (issue #3739).
    pub(crate) asyncgen_hooks_inited: bool,
    /// CPython's `ag_origin_or_finalizer`: the `finalizer` hook captured by
    /// that first call, called with the async generator when it is dropped
    /// unfinished instead of closing it in place (issue #3739).
    pub(crate) asyncgen_finalizer: Option<Value>,
}

/// Heap-allocated execution state for a suspended generator.
/// Stored type-erased inside `Value::generator()` via `Box<dyn Any>`.
pub(crate) struct GeneratorFrame {
    pub(crate) code: Rc<crate::bytecode::FnCode>,
    /// The suspended frame's register file.  A tight `Vec<Value>` (sized to the
    /// body's `num_regs`) rather than the dispatch loop's inline-16 `RegsBuf`
    /// (#2257): a suspended generator keeps its register file alive for its whole
    /// lifetime, and the 128-byte inline buffer wasted ~96 bytes for the common
    /// small-bodied generator.  Never moved out of the frame — the dispatch loop
    /// (native resume and the #2253 trampoline) operates on a `RegSlice` *into*
    /// this buffer — so a `Vec` needs no per-resume conversion; the one-time tight
    /// allocation is paid at generator creation.
    pub(crate) regs: Vec<Value>,
    /// Indexed cell slots (`0..own_cell_count` own cells + `own_cell_count..`
    /// captured closure cells) persisted across generator suspensions (#452).
    /// Stored as a tight `Box<[CellSlot]>` (16 bytes, zero heap allocation when
    /// empty) rather than an inline `SmallVec` so `GeneratorFrame` stays compact.
    pub(crate) cells: Box<[pyrust_core::CellSlot]>,
    pub(crate) iters: ItersBuf,
    /// Program counter for the NEXT instruction to execute on resumption.
    pub(crate) pc: usize,
    /// The value from an explicit `return val` inside this generator.
    /// Set by `resume_generator_with_exc` when `FrameOutcome::Returned(val)`
    /// is received, so that `YieldFrom` can capture `StopIteration.value`
    /// from the sub-iterator's frame.
    pub(crate) last_return_value: Option<Value>,
    /// The name of the generator function, used to populate traceback frames
    /// when an exception propagates out of the generator body (issue #908).
    /// `Arc<str>` so `.clone()` in `resume_generator_with_exc` is a
    /// reference-count bump rather than a heap allocation on every resume.
    /// This is the *compile-time* name behind tracebacks and `co_name`; the
    /// Python-visible `__name__` / `__qualname__` pair a user can reassign
    /// lives on the owning `GeneratorCell`, outside the state this frame
    /// occupies, so that it reads back while the body runs (#2978).
    pub(crate) fn_name: std::sync::Arc<str>,
    /// Originating `UserFunction` for `gi_code` / `f_code` introspection on
    /// both suspended and running generator frames (#2980).
    pub(crate) function: Rc<pyrust_core::UserFunction>,
    /// Shared writable `__name__` / `__qualname__` cell also held by the owning
    /// `GeneratorCell`.  Read on `Drop` so CPython's never-awaited coroutine
    /// warning reports the coroutine's current `__qualname__` (issue #2981).
    pub(crate) display_names: Rc<std::cell::RefCell<pyrust_core::GeneratorNames>>,
    /// Lazily allocated cold exception, async-generator ownership, and
    /// introspection state (issue #3162).
    ///
    /// Interior mutability lets an active `VmFrameView` reach the persistent
    /// `frame_cache` through its shared generator pointer without creating a
    /// raw-derived `&mut GeneratorFrame` or moving the cache through the hot
    /// resume/yield path. Callers with `&mut GeneratorFrame` use
    /// `self.cold.get_mut()` with zero runtime borrow-check overhead.
    pub(crate) cold: std::cell::RefCell<Option<Box<GenColdState>>>,
    /// The destination register of the most recent `Yield` instruction.
    /// On the next resumption this register receives the sent value
    /// (`Value::none()` for `next()`, the caller's argument for `send()`).
    /// Meaningless until the generator has yielded at least once (`pc != 0`).
    pub(crate) yield_dst: crate::bytecode::Reg,
    /// Instruction index of the `yield` / `yield from` the generator is
    /// currently suspended at (`0` before the first yield).  Its source line
    /// is restored into the dispatch loop's `cur_line` on a `throw()` /
    /// `close()` resume so that an exception caught inside the body reports
    /// the yield line — not the throw call site — in its traceback (issue
    /// #2445).  Kept as a pc and resolved only there, so a yield does not
    /// search the line table (#3638).
    pub(crate) suspended_pc: u32,
    pub(crate) done: bool,
    /// True when this frame backs a *coroutine* (an `async def` body, issue
    /// #1039) rather than a plain generator.  Coroutines reuse the entire
    /// suspend/resume machinery but report `type(coro).__name__ == "coroutine"`,
    /// render a `<coroutine object …>` repr, and are NOT iterable with `for`.
    pub(crate) is_coroutine: bool,
    /// This frame holds one `pyrust_core::note_finalizable_instance` count:
    /// it may need finalizing when dropped, so the VM polls the finalizer
    /// queue per instruction while it is alive (issue #3739).
    pub(crate) finalizer_counted: bool,
    /// PEP 442: finalization was already queued for this activation, so it is
    /// never queued again (a generator that ignores `GeneratorExit` is freed
    /// silently the second time it becomes unreachable, issue #3739).
    pub(crate) finalized: bool,
    /// Precomputed 1-byte fast-resume flag (#4167). Sits in existing trailing
    /// padding (0 bytes added to `GeneratorFrame`).
    ///
    /// Non-zero (`1`) guarantees ALL of:
    /// `!is_coroutine && !done && !code.has_exc_handlers && !has_exc_state &&
    ///  !at_yield_from && !has_frame_cache && pc != 0`.
    /// Stored in a `Cell<u8>` so `with_frame_cache_mut(&self, ...)` clears it
    /// immediately upon `gi_frame` / `sys._getframe()` materialization.
    pub(crate) fast_resumable: std::cell::Cell<u8>,
}

impl GeneratorFrame {
    /// Recompute [`Self::fast_resumable`] after a state transition (yield,
    /// return, throw, or cold exc-state update).
    #[inline]
    pub(crate) fn refresh_fast_resumable(&mut self) {
        let ok = !self.is_coroutine
            && !self.done
            && !self.code.has_exc_handlers
            && self.pc != 0
            && !self.has_exc_state_mut()
            && !self
                .cold
                .get_mut()
                .as_ref()
                .is_some_and(|c| c.frame_cache.is_some())
            && !matches!(
                self.code.insns.get(self.pc),
                Some(crate::bytecode::Insn::YieldFrom { .. })
            );
        self.fast_resumable.set(u8::from(ok));
    }
    /// Whether this activation could run Python code when finalized, so its
    /// creation must keep the VM polling the finalizer queue (issue #3739).
    /// Plain and async generators whose body has a `try` / `with` region
    /// qualify; coroutines are not closed on drop here.
    #[inline]
    pub(crate) fn wants_finalizer_polling(code: &crate::bytecode::FnCode) -> bool {
        code.is_generator && code.has_exc_handlers
    }

    /// Whether dropping this unfinished activation must finalize it, as
    /// CPython's `_PyGen_Finalize` does (issue #3739):
    /// - an async generator whose first iteration captured a
    ///   `sys.set_asyncgen_hooks` finalizer hands itself to that hook;
    /// - otherwise a started generator is closed when `GeneratorExit` raised
    ///   at its suspension point would run code: the point is inside a `try`
    ///   / `with` region, or (plain generators) a `yield from` whose
    ///   sub-iterator `close()` must reach.
    ///
    /// An unstarted generator is never closed, matching `gen_close`'s
    /// `FRAME_CREATED` shortcut; a finished one has nothing left to run.
    pub(crate) fn needs_finalization(&self) -> bool {
        if self.done || self.finalized || (self.is_coroutine && !self.code.is_generator) {
            return false;
        }
        let cold = self.cold.borrow();
        if self.is_coroutine
            && cold
                .as_deref()
                .is_some_and(|cold| cold.asyncgen_finalizer.is_some())
        {
            return true;
        }
        if self.pc == 0 {
            return false;
        }
        let at_yield_from = matches!(
            self.code.insns.get(self.pc),
            Some(crate::bytecode::Insn::YieldFrom { .. })
        );
        if at_yield_from && !self.is_coroutine {
            return true;
        }
        // `GeneratorExit` is raised where the frame suspended: at the
        // `YieldFrom` itself (it re-runs on resume), or at the `Yield` just
        // before the resume pc.
        let raise_pc = if at_yield_from { self.pc } else { self.pc - 1 };
        if self.code.exc_table.is_empty() {
            cold.as_deref()
                .is_some_and(|cold| !cold.exc_handlers.is_empty())
        } else {
            self.code
                .exc_table
                .get(raise_pc)
                .is_some_and(|&h| h != crate::bytecode::EXC_NO_HANDLER)
        }
    }

    /// Hand a dying activation to the interpreter's finalizer queue (issue
    /// #3739). `Drop` must not run Python, and this allocation is going away,
    /// so its state moves into a fresh generator object (as the `__del__`
    /// queue does for an instance whose last reference was a bare `Rc`) that
    /// the next safepoint closes or passes to the async-generator finalizer
    /// hook. It is marked finalized so it is never queued twice.
    #[cold]
    #[inline(never)]
    fn queue_finalization(&mut self) {
        let revived = GeneratorFrame {
            code: Rc::clone(&self.code),
            regs: std::mem::take(&mut self.regs),
            cells: std::mem::take(&mut self.cells),
            iters: std::mem::take(&mut self.iters),
            pc: self.pc,
            last_return_value: self.last_return_value.take(),
            fn_name: std::sync::Arc::clone(&self.fn_name),
            function: Rc::clone(&self.function),
            display_names: Rc::clone(&self.display_names),
            cold: std::cell::RefCell::new(self.cold.get_mut().take()),
            yield_dst: self.yield_dst,
            suspended_pc: self.suspended_pc,
            done: false,
            is_coroutine: self.is_coroutine,
            finalizer_counted: false,
            finalized: true,
            fast_resumable: std::cell::Cell::new(0),
        };
        self.done = true;
        self.fast_resumable.set(0);
        let kind = if self.is_coroutine {
            pyrust_core::GeneratorKind::AsyncGenerator
        } else {
            pyrust_core::GeneratorKind::Generator
        };
        let object = Value::generator_frame(
            Box::new(revived),
            kind,
            Rc::clone(&self.display_names),
            self.function.iterable_coroutine.get(),
            Rc::clone(&self.function),
        );
        pyrust_core::queue_object_finalizer(object);
    }

    /// Release the locals of a finished generator. CPython clears a
    /// generator's frame when its body ends, so objects it kept alive are
    /// freed (and finalized) then, not when the generator object itself dies
    /// (issue #3341).
    #[cold]
    pub(crate) fn release_locals(&mut self) {
        for reg in &mut self.regs {
            *reg = Value::unset();
        }
    }

    /// True when this frame backs an *async generator* (`async def` body that
    /// also contains `yield`, issue #2280): `is_coroutine` (async def) AND
    /// `code.is_generator` (has a bare `yield`).  Async generators reuse the
    /// suspend/resume machinery but report `type(g).__name__ == "async_generator"`,
    /// are driven by `__anext__`/`asend` rather than `for`/`next()`, and
    /// distinguish a bare `yield v` (→ produced item) from an inner-`await`
    /// suspension (→ propagate to the event loop).
    pub(crate) fn is_async_generator(&self) -> bool {
        self.is_coroutine && self.code.is_generator
    }

    /// True if this suspended generator carries any persisted PEP 3134
    /// exception context (`handled_exc_slice`, `active_exception`, or
    /// `exc_saved_active_slice`).
    #[cfg(test)]
    #[inline]
    pub(crate) fn has_exc_state(&self) -> bool {
        self.cold.borrow().as_ref().is_some_and(|cold| {
            !cold.handled_exc_slice.is_empty()
                || cold.active_exception.is_some()
                || !cold.exc_saved_active_slice.is_empty()
        })
    }

    /// True if this suspended generator carries any persisted PEP 3134
    /// exception context, checked via `RefCell::get_mut` (zero runtime
    /// borrow-check overhead on the generator-drive hot path, #4133).
    #[inline(always)]
    pub(crate) fn has_exc_state_mut(&mut self) -> bool {
        self.cold.get_mut().as_ref().is_some_and(|cold| {
            !cold.handled_exc_slice.is_empty()
                || cold.active_exception.is_some()
                || !cold.exc_saved_active_slice.is_empty()
        })
    }

    /// True if this generator has materialized a persistent `VmFrameCache`.
    #[inline]
    pub(crate) fn has_frame_cache(&self) -> bool {
        self.cold
            .borrow()
            .as_ref()
            .is_some_and(|cold| cold.frame_cache.is_some())
    }

    /// Read this generator's persistent `VmFrameCache`, if present, without
    /// allocating `GenColdState`.
    #[inline]
    pub(crate) fn with_frame_cache<R>(&self, read: impl FnOnce(Option<&VmFrameCache>) -> R) -> R {
        let cold = self.cold.borrow();
        let cache = cold.as_deref().and_then(|c| c.frame_cache.as_deref());
        read(cache)
    }

    /// Mutably update this generator's persistent `VmFrameCache`, lazily
    /// allocating `GenColdState` if needed.
    #[inline]
    pub(crate) fn with_frame_cache_mut<R>(
        &self,
        update: impl FnOnce(&mut Option<Box<VmFrameCache>>) -> R,
    ) -> R {
        let mut cold = self.cold.borrow_mut();
        let state = cold.get_or_insert_with(|| Box::new(GenColdState::default()));
        let res = update(&mut state.frame_cache);
        if state.frame_cache.is_some() {
            self.fast_resumable.set(0);
        }
        res
    }

    /// Take all persisted exception state needed to resume this generator,
    /// without allocating `GenColdState` when none is present.
    #[inline]
    pub(crate) fn take_resume_exc_state(
        &mut self,
    ) -> (
        ExcHandlersBuf,
        HandledExcBuf,
        Option<Value>,
        Vec<ExcSavedState>,
    ) {
        match self.cold.get_mut().as_deref_mut() {
            Some(cold) => (
                std::mem::take(&mut cold.exc_handlers),
                std::mem::take(&mut cold.handled_exc_slice),
                cold.active_exception.take(),
                std::mem::take(&mut cold.exc_saved_active_slice),
            ),
            None => (
                ExcHandlersBuf::new(),
                HandledExcBuf::new(),
                None,
                Vec::new(),
            ),
        }
    }

    /// Persist exception state captured at yield time without allocating
    /// `GenColdState` when the generator yielded outside any exception handler.
    #[inline]
    pub(crate) fn store_yield_exc_state(
        &mut self,
        exc_handlers: ExcHandlersBuf,
        handled_exc_slice: HandledExcBuf,
        active_exception: Option<Value>,
        exc_saved_active_slice: Vec<ExcSavedState>,
    ) {
        let is_empty = exc_handlers.is_empty()
            && handled_exc_slice.is_empty()
            && active_exception.is_none()
            && exc_saved_active_slice.is_empty();
        if is_empty {
            if let Some(cold) = self.cold.get_mut().as_deref_mut() {
                cold.exc_handlers.clear();
                cold.handled_exc_slice.clear();
                cold.active_exception = None;
                cold.exc_saved_active_slice.clear();
            }
        } else {
            let cold = self
                .cold
                .get_mut()
                .get_or_insert_with(|| Box::new(GenColdState::default()));
            cold.exc_handlers = exc_handlers;
            cold.handled_exc_slice = handled_exc_slice;
            cold.active_exception = active_exception;
            cold.exc_saved_active_slice = exc_saved_active_slice;
            self.fast_resumable.set(0);
        }
    }

    /// True when an async-generator awaitable currently owns this generator
    /// (including while suspended at an inner `await`).
    #[inline]
    pub(crate) fn has_async_gen_running_owner(&self) -> bool {
        self.cold
            .try_borrow()
            .ok()
            .and_then(|cold| cold.as_deref().map(|c| c.async_gen_running_owner.is_some()))
            .unwrap_or(false)
    }

    /// Inspect the current async-generator running owner without allocating.
    #[inline]
    pub(crate) fn async_gen_running_owner(&mut self) -> Option<&std::rc::Weak<GeneratorCell>> {
        self.cold
            .get_mut()
            .as_deref()
            .and_then(|cold| cold.async_gen_running_owner.as_ref())
    }

    /// Install the async-generator running owner, lazily allocating
    /// `GenColdState`.
    #[inline]
    pub(crate) fn set_async_gen_running_owner(&mut self, owner: std::rc::Weak<GeneratorCell>) {
        let cold = self
            .cold
            .get_mut()
            .get_or_insert_with(|| Box::new(GenColdState::default()));
        cold.async_gen_running_owner = Some(owner);
    }

    /// Clear the async-generator running owner without allocating.
    #[inline]
    pub(crate) fn clear_async_gen_running_owner(&mut self) {
        if let Some(cold) = self.cold.get_mut().as_deref_mut() {
            cold.async_gen_running_owner = None;
        }
    }
}

impl Drop for GeneratorFrame {
    /// Emit CPython's `RuntimeWarning: coroutine '<name>' was never awaited`
    /// when a *coroutine* object is dropped without ever having been driven
    /// (issue #2306).
    ///
    /// A coroutine that was awaited / driven by the event loop has advanced
    /// past its entry (`pc != 0`) or finished (`done`), so the never-started
    /// condition is `pc == 0 && !done`.  Async generators (`code.is_generator`)
    /// and plain generators (`!is_coroutine`) are excluded — the warning is
    /// coroutine-specific.
    ///
    /// This fires once, when the backing `Rc` drops (cold path — never on the
    /// resume hot path).  We match CPython's interpreter-shutdown GC shape,
    /// `sys:1: RuntimeWarning: ...`, written to stderr; the file/line, source
    /// line, and tracemalloc-hint form (emitted on an immediate `del`) is not
    /// reproduced because pyrust has no deterministic mid-program object
    /// finalisation point.
    ///
    /// A plain or async generator dropped unfinished is instead queued for
    /// finalization (issue #3739, see [`GeneratorFrame::needs_finalization`]).
    fn drop(&mut self) {
        if self.finalizer_counted {
            pyrust_core::release_finalizable_instance();
        }
        if self.needs_finalization() {
            self.queue_finalization();
            return;
        }
        if self.is_coroutine && !self.code.is_generator && self.pc == 0 && !self.done {
            use std::io::Write;
            let qualname = self.display_names.borrow().qualname.clone();
            let mut stderr = std::io::stderr().lock();
            let _ = writeln!(
                stderr,
                "sys:1: RuntimeWarning: coroutine '{}' was never awaited",
                qualname
            );
        }
    }
}

/// Awaitable returned by `async_generator.__anext__()` / `.asend(v)` (issue
/// #2280).  Wraps the async generator's state cell plus the value to send into
/// the next resumption (`None` for `__anext__`, the user's argument for
/// `asend`) and the optional exception to inject (`athrow`/`aclose`).  Stored
/// type-erased inside a `Value::generator` so that `get_awaitable` accepts it
/// and `YieldFrom` drives it: each drive step resumes the async generator once
/// and, per the yield/await duality, either completes the await with the
/// produced item (a bare `yield v` → `StopIteration(v)`), propagates an
/// inner-`await` suspension upward (yields the scheduling point), or raises
/// `StopAsyncIteration` when the generator is exhausted.
pub(crate) struct AsyncGenASend {
    /// The async generator's state cell (its `GeneratorFrame`).
    pub(crate) agen: Rc<GeneratorCell>,
    /// Value to send into the next resume (the `asend` argument; `None` for
    /// `__anext__`).  Taken on the first drive step, then `None` thereafter.
    pub(crate) send_value: Option<Value>,
    /// Exception to inject on the first drive step (`athrow`/`aclose`).
    pub(crate) throw_exc: Option<PyError>,
    /// True once the first drive step has run, so subsequent steps (when the
    /// inner `await` re-enters) forward their caller-sent value rather than
    /// re-sending the original argument / re-injecting the exception.
    pub(crate) started: bool,
    /// True once this one-shot awaitable has completed or raised. Further
    /// `send()` attempts raise CPython's reuse RuntimeError.
    pub(crate) done: bool,
    /// Selects CPython's `aclose()/athrow()` reuse diagnostic instead of the
    /// `__anext__()/asend()` spelling after the injection value is consumed.
    pub(crate) is_close_or_throw: bool,
    /// True for the `aclose()` awaitable: a `GeneratorExit` injection whose
    /// `GeneratorExit` / `StopAsyncIteration` / `StopIteration` outcome completes
    /// the await with `None` (rather than propagating), and whose *yield* is a
    /// `RuntimeError("async generator ignored GeneratorExit")`.
    pub(crate) is_aclose: bool,
}

/// Awaitable returned by two-argument `anext(aiter, default)` (issue #2983).
/// Stores the raw value returned by `aiter.__anext__()` and the fallback
/// `default_value`; driving it via `await`/`send`/`__next__`/`throw` resolves
/// `wrapped` with `get_awaitable`, forwards the step, and turns any
/// `StopAsyncIteration` (including subclasses) into `StopIteration(default_value)`
/// without awaiting `default_value`.
pub(crate) struct AnextAwaitable {
    pub(crate) wrapped: Value,
    pub(crate) default_value: Value,
}

/// Call-trampoline frame (#2234): what the caller needs restored when a
/// trampolined Python→Python callee returns.  Owned by `Interpreter::tramp_stack`
/// across nested VM entries (#3159).
pub(crate) struct TrampFrame {
    /// Counts this explicit Python frame in the thread-wide recursion depth,
    /// including when a full arena forces a nested native VM entry.
    _depth_guard: CallDepthGuard,
    /// Caller's register slice (raw pointer into its own — stable — register
    /// buffer; valid until this frame is restored).
    saved_regs: RegSlice,
    /// Caller's cell slice (restored when the trampolined callee returns).
    saved_cells: CellSlice,
    /// Caller's resume pc (already advanced past the call instruction).
    saved_pc: usize,
    /// Caller register that receives the call's result, with
    /// [`TRAMP_DST_CONSTRUCTOR`] set for a plain-class constructor frame
    /// (#3567). A flag bit rather than a field keeps `TrampFrame` at its
    /// size, which every trampolined call pushes and pops.
    dst: u32,
    /// Caller's base offset in `tramp_arena` (`usize::MAX` for the bottom,
    /// natively-called frame, which uses the param `regs`).
    saved_base: usize,
    /// Caller's `code` pointer, `num_locals`, and env — restored when the callee
    /// returns.  (Equal to the callee's for a self-recursive call; differ for a
    /// general Python→Python call.)
    saved_code_ptr: *const crate::bytecode::FnCode,
    saved_num_locals: u32,
    /// `None` when callee shares the caller's environment (`Rc::ptr_eq`),
    /// avoiding an `Rc::clone` + `Rc::drop` on every intra-module call (#2924).
    saved_env: Option<EnvRef>,
    /// Cache key owned by this callee evaluation. Boxed so plain `Insn::Call`
    /// frames pay 8 B (null niche) instead of a 48 B inline `MemoKey` (#2924).
    memo_key: Option<Box<MemoKey>>,
    /// Index of the caller's loop-iterator slots on
    /// `Interpreter::parked_iter_slots` while a callee that contains `for`
    /// loops runs on fresh slots of its own (#3377, moved off TLS in #4167),
    /// or [`NO_PARKED_ITER_SLOTS`] for a loop-free callee. Bit 30
    /// ([`PARKED_ITER_HAS_CACHE`]) records whether a non-empty
    /// `iter_next_cache` was also parked on [`PARKED_TRAMP_ITER_CACHES`].
    parked_iter_slots: u32,
}

const _: () = assert!(std::mem::size_of::<TrampFrame>() == 88);

/// The fields `Interpreter::vm_tramp_commit_frame` writes one by one into a
/// reserved `tramp_stack` slot and `Interpreter::vm_tramp_return` reads back
/// field by field (#4144). This exhaustive pattern stops compiling when a
/// `TrampFrame` field is added or renamed, so neither list can silently drift.
#[allow(dead_code)]
fn tramp_frame_fields(frame: TrampFrame) {
    let TrampFrame {
        _depth_guard,
        saved_regs: _,
        saved_cells: _,
        saved_pc: _,
        dst: _,
        saved_base: _,
        saved_code_ptr: _,
        saved_num_locals: _,
        saved_env: _,
        memo_key: _,
        parked_iter_slots: _,
    } = frame;
}

/// [`TrampFrame::parked_iter_slots`] value for a callee without `for` loops.
const NO_PARKED_ITER_SLOTS: u32 = u32::MAX;

/// [`TrampFrame::parked_iter_slots`] value for a loop-free frame with a
/// special return: a constructor frame (#3567) or a binary-operator dunder
/// frame (#3572). It parks nothing, but differs from
/// [`NO_PARKED_ITER_SLOTS`], so the return's existing single test routes
/// every such frame to the out-of-line path and plain returns pay nothing for
/// them.  Real handles stay below it.
const SPECIAL_RETURN_NO_PARKED_ITER_SLOTS: u32 = u32::MAX - 1;

/// Flag bit inside [`TrampFrame::parked_iter_slots`] indicating that the
/// caller's `iter_next_cache` was non-empty and parked on
/// [`PARKED_TRAMP_ITER_CACHES`] (#4167). Clear on the common `range`/`list`/
/// `tuple` loop path so parking/unparking touches only 40 B `ItersBuf` on
/// `Interpreter::parked_iter_slots`.
const PARKED_ITER_HAS_CACHE: u32 = 1 << 30;
const PARKED_ITER_HANDLE_MASK: u32 = (1 << 30) - 1;

/// Out-of-range `pc` a returning constructor frame (#3567) leaves when its
/// `__init__` returned a value: the dispatch loop's out-of-range branch then
/// raises `Interpreter::cold.pending_caller_raise` at the caller's call site.
/// Never a real instruction index, nor any code's `insns.len()`.
const VM_PC_PENDING_RAISE: usize = usize::MAX;

/// Out-of-range `pc` a returning binary-operator dunder frame (#3572) leaves
/// when the dunder returned `NotImplemented`: the dispatch loop's
/// out-of-range branch then finishes the caller's `BinOp` (whose resume pc
/// waits in `Interpreter::cold.pending_binary_resume`) through the rest of
/// the generic dispatch chain.
const VM_PC_PENDING_BINARY_RESUME: usize = usize::MAX - 1;

/// [`TrampFrame::dst`] flag of a frame running a planned `__init__` for
/// `Cls(*args)` (#3567). Its return delivers the instance parked in the
/// hidden arena slot above the callee's registers instead of the returned
/// value. Register indices never reach this bit. Such a frame's
/// `parked_iter_slots` is never [`NO_PARKED_ITER_SLOTS`].
const TRAMP_DST_CONSTRUCTOR: u32 = 1 << 31;

/// [`TrampFrame::dst`] flag of a frame running a cached user-class binary
/// operator dunder (#3572). Its return checks for `NotImplemented`, which
/// hands the caller's `BinOp` back to the generic dispatch chain instead of
/// storing the value. Like a constructor frame, such a frame's
/// `parked_iter_slots` is never [`NO_PARKED_ITER_SLOTS`].
const TRAMP_DST_BINARY_DUNDER: u32 = 1 << 30;

/// [`TrampFrame::dst`] flag of a frame running a user-class iterator's plain
/// `__next__` for the `Insn::ForIter` just before its caller's resume pc
/// (#3682). Its return stores the item like an ordinary call, and a
/// `StopIteration` unwinding out of it ends the caller's loop instead of
/// propagating: [`Interpreter::vm_unwind_error`] resumes the caller at the
/// `ForIter`'s exit. Like a constructor frame, such a frame's
/// `parked_iter_slots` is never [`NO_PARKED_ITER_SLOTS`].
const TRAMP_DST_FOR_ITER_NEXT: u32 = 1 << 29;

/// Every [`TrampFrame::dst`] flag that selects a special return.
const TRAMP_DST_SPECIAL_RETURN: u32 =
    TRAMP_DST_CONSTRUCTOR | TRAMP_DST_BINARY_DUNDER | TRAMP_DST_FOR_ITER_NEXT;

/// [`TrampFrame::dst`] flags that require an out-of-line return handler
/// (`TRAMP_DST_FOR_ITER_NEXT` returns inline in `vm_tramp_return`, #4167).
const TRAMP_DST_NONPLAIN_RETURN: u32 = TRAMP_DST_CONSTRUCTOR | TRAMP_DST_BINARY_DUNDER;

thread_local! {
    /// Cold side stack of callers' non-empty `iter_next_cache` buffers parked
    /// by loop-bearing trampolined callees (#4167), keyed by their
    /// `Interpreter::parked_iter_slots` index. Untouched when
    /// `iter_next_cache.is_empty()` (the common case).
    static PARKED_TRAMP_ITER_CACHES: std::cell::RefCell<Vec<(u32, IterCacheBuf)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

impl TrampFrame {
    #[inline]
    pub(crate) fn saved_regs_ptr(&self) -> *mut Value {
        self.saved_regs.non_null_ptr().as_ptr()
    }

    #[inline]
    pub(crate) fn saved_pc(&self) -> usize {
        self.saved_pc
    }

    #[inline]
    pub(crate) fn saved_code_ptr(&self) -> *const crate::bytecode::FnCode {
        self.saved_code_ptr
    }

    #[inline]
    pub(crate) fn saved_cur_line(&self) -> u32 {
        // SAFETY: `saved_code_ptr` points at the caller's live `FnCode`
        // for the full lifetime of this `TrampFrame`.
        let caller_code = unsafe { &*self.saved_code_ptr };
        caller_code.line_at(self.saved_pc.saturating_sub(1))
    }
}

/// Placeholder left inside a generator's state cell (`Rc<GeneratorCell>`)
/// while its `GeneratorFrame` is checked out and being driven (#2253).  Keeps the
/// cell's contents valid (and the borrow released) during the drive, and lets a
/// re-entrant `ForIter` on the same generator recognise "already executing"
/// (→ `ValueError`) instead of mis-reading it as an exhausted iterator.
pub(super) struct GenDriving;

/// [`GenDriveFrame::exit_pc`] of a generator driven by a canonical `next(g)`,
/// `next(g, default)` or `g.send(v)` call (#3638) instead of a `ForIter`. A
/// yield delivers the value to the call's destination register exactly like a
/// loop drive; a return finishes the call out of line (the default, or
/// `StopIteration` raised at the call site). Never a real instruction index.
const GEN_DRIVE_EXIT_CALL: usize = usize::MAX;

/// Outcome of the VM's canonical `next(g)` / `next(g, default)` path
/// (`Interpreter::vm_exec_next_call`, #3638).
enum NextCallOutcome {
    /// A generator is now driving on the trampoline; its yield or return
    /// finishes the call.
    Driving,
    /// The call's result.
    Done(Value),
    /// Not handled: take the generic call path.
    Generic,
}

/// [`GenDriveFrame::parked_iter_cache`] sentinel when the consumer had no
/// populated `UserDefined` iterator cache to park (or the driven generator is
/// loop-free, #4133).
const NO_PARKED_ITER_CACHE: u32 = u32::MAX;

thread_local! {
    /// Consumers' non-empty `iter_next_cache` buffers parked while a
    /// loop-bearing generator drives on `gen_drive_stack` (#4133), innermost
    /// last. Strictly LIFO on one OS thread, matching [`PARKED_ITER_SLOTS`].
    static PARKED_ITER_CACHES: std::cell::RefCell<Vec<IterCacheBuf>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Outcome of attempting to switch the dispatch loop into a plain generator
/// via [`Interpreter::vm_try_enter_gen_drive`] (#4133).
enum GenDriveEnter {
    /// Generator frame checked out and installed on `gen_drive_stack`.
    Entered,
    /// Generator is already exhausted (`frame.done == true`).
    Exhausted,
    /// Generator cannot be driven on the trampoline (hooks armed, dynamic
    /// `exc_handlers`, `has_exc_handlers`, `YieldFrom`, re-entrant running,
    /// non-`None` sent to fresh generator, etc.); caller runs generic fallback.
    Fallback(Rc<GeneratorCell>),
}

/// Generator-trampoline frame (#2253, slimmed in #4133): the generator's
/// checked-out frame plus the consumer state restored when the generator
/// yields / returns / raises. Owned by `Interpreter::gen_drive_stack` across
/// nested VM entries (#3159).
///
/// - Consumer `iters` are swapped in place with `gframe.iters` when
///   `gframe.code.num_iters != 0` (untouched for loop-free generators).
/// - Consumer `iter_next_cache` is parked out-of-line on
///   [`PARKED_ITER_CACHES`] only when non-empty and `num_iters != 0`.
/// - Consumer dynamic `exc_handlers` are gated empty on entry, matching
///   [`TrampFrame`].
pub(crate) struct GenDriveFrame {
    /// Counts this generator frame in the same thread-wide recursion depth as
    /// native and call-trampolined Python frames.
    _depth_guard: CallDepthGuard,
    /// The generator's state cell; the checked-out frame is written back here on
    /// yield / return / error.
    state_rc: Rc<GeneratorCell>,
    /// The checked-out generator frame (a placeholder occupies the cell while it
    /// is driving, so the frame's heap address — and a `RegSlice` into its
    /// `regs` — stays stable).
    gframe: Box<GeneratorFrame>,
    /// Consumer's register slice (stable buffer; restored on switch-back).
    saved_regs: RegSlice,
    /// Consumer's cell slice (restored on switch-back).
    saved_cells: CellSlice,
    /// Consumer pc after the `ForIter` (resume point on a yield).
    saved_pc: usize,
    /// Consumer's `ForIter` loop-exit pc (jumped to on a generator return), or
    /// [`GEN_DRIVE_EXIT_CALL`] for a `next(g)` / `g.send(v)` call drive (#3638).
    exit_pc: usize,
    /// A call drive's `next(g, default)` fallback, delivered instead of
    /// `StopIteration` when the generator returns; unset otherwise.
    call_default: Value,
    /// Consumer register that receives each yielded value.
    dst: u32,
    /// Consumer's `tramp_active_base`.
    saved_base: usize,
    saved_code_ptr: *const crate::bytecode::FnCode,
    saved_num_locals: u32,
    /// `None` when the generator shares the consumer's environment
    /// (`Rc::ptr_eq`), avoiding `Rc::clone` + `Rc::drop` on intra-module
    /// yields (#4133).
    saved_env: Option<EnvRef>,
    /// Handle into [`PARKED_ITER_CACHES`], or [`NO_PARKED_ITER_CACHE`].
    parked_iter_cache: u32,
    /// `tramp_stack` depth at switch-in (error-unwind floor for this generator).
    tramp_floor: u32,
}

const _: () = assert!(std::mem::size_of::<GenDriveFrame>() == 112);

impl GenDriveFrame {
    #[inline]
    pub(crate) fn saved_regs_ptr(&self) -> *mut Value {
        self.saved_regs.non_null_ptr().as_ptr()
    }

    #[inline]
    pub(crate) fn saved_pc(&self) -> usize {
        self.saved_pc
    }

    #[inline]
    pub(crate) fn saved_code_ptr(&self) -> *const crate::bytecode::FnCode {
        self.saved_code_ptr
    }

    #[inline]
    pub(crate) fn saved_cur_line(&self) -> u32 {
        // SAFETY: `saved_code_ptr` points at the consumer's live `FnCode`
        // for the full lifetime of this `GenDriveFrame`.
        let caller_code = unsafe { &*self.saved_code_ptr };
        caller_code.line_at(self.saved_pc.saturating_sub(1))
    }
}

/// Mutable references to the dispatch loop's live frame state, handed to the
/// cold error unwinder ([`Interpreter::vm_unwind_error`]) so the heavy
/// interleaved unwinding logic lives in a single `#[inline(never)]` function
/// rather than being duplicated into the stack frame at all ~180 `vm_try!` sites
/// (which, in debug builds, inflated the frame enough to overflow the native
/// stack on deep non-trampolined recursion).
struct UnwindState<'a> {
    regs: &'a mut RegSlice,
    cells: &'a mut CellSlice,
    /// Used by `vm_enter_gen_drive` (saved as the consumer resume pc, then set to
    /// the generator's pc). The unwinder restores each popped trampolined
    /// frame's caller pc here but reports the handler pc to resume at via
    /// `Resume`.
    pc: &'a mut usize,
    code_ptr: &'a mut *const crate::bytecode::FnCode,
    num_locals: &'a mut u32,
    iters: &'a mut ItersBuf,
    iter_next_cache: &'a mut IterCacheBuf,
    exc_handlers: &'a mut ExcHandlersBuf,
    tramp_active_base: &'a mut usize,
    /// High-water floor in `Interpreter::tramp_stack` for this VM entry (#3159).
    tramp_base: usize,
    /// High-water floor in `Interpreter::gen_drive_stack` for this VM entry (#3159).
    gen_base: usize,
    exc_ctx_frame_base: usize,
    exc_saved_active_frame_base: usize,
    /// Cached pointer to this OS thread's `CALL_DEPTH` cell (zero TLS lookup
    /// and zero cold-heap pointer chase per trampolined call or generator
    /// yield, #4167).
    call_depth_cell: *const std::cell::Cell<usize>,
}

/// Result of [`Interpreter::vm_unwind_error`].
enum UnwindOutcome {
    /// A generator consumer, or the caller of an unwound trampolined frame
    /// (#3571), caught the error: resume the dispatch loop here.
    Resume(usize),
    /// A `StopIteration` ended the `for` loop whose trampolined `__next__`
    /// raised it (#3682): continue the restored frame at this loop exit.
    /// Unlike [`Self::Resume`] no handler ran, so the frame keeps its own env
    /// (it may be a trampolined callee from another module).
    Continue(usize),
    /// The error escaped every active frame: return it from the VM.
    Escape(PyError),
}

/// Explicit suspension state for a generator frame.
///
/// Replaces the old `GEN_SAVE` thread-local + `GenSaveState` tuple alias.
/// All suspension state is now carried as a struct field in `FrameOutcome::Yielded`
/// rather than smuggled through a side-channel.
pub(crate) struct GenSaveState {
    pub(crate) iters: ItersBuf,
    pub(crate) exc_handlers: ExcHandlersBuf,
    pub(crate) pc: usize,
    pub(crate) handled_exc_slice: HandledExcBuf,
    pub(crate) active_exception: Option<Value>,
    /// Parallel save-stack slice for `exc_saved_active`, split off at yield
    /// time alongside `handled_exc_slice` and re-extended on resume.
    pub(crate) exc_saved_active_slice: Vec<ExcSavedState>,
    /// Destination register of the `Yield` that produced this suspension.
    /// Carried here so `resume_generator_with_exc` can persist it onto
    /// `GeneratorFrame::yield_dst` for the subsequent send() call.
    pub(crate) yield_dst: crate::bytecode::Reg,
    /// Instruction index of the `Yield` that produced this suspension,
    /// persisted onto `GeneratorFrame::suspended_pc` (issue #2445).
    pub(crate) suspended_pc: u32,
}

/// Outcome of executing a generator frame (returned by `run_bytecode_inner` and
/// `run_bytecode_inner_impl`).
///
/// Generator outcomes are explicit values, not errors, except for StopIteration
/// which is the user-visible error contract.  Using a dedicated enum here avoids
/// the old pattern of abusing `Result::Err` as a control-flow channel for yield.
///
/// - `Returned(v)` — frame returned (fell off the end or hit `return`).
/// - `Yielded { value, saved }` — frame yielded; resume state is in `saved`.
///
/// For callers that don't execute generators (`run_bytecode`), `Yielded` is
/// unreachable and the `Returned` value is extracted directly.
///
/// `GenSaveState` is boxed (#3159) so every synchronous `run_bytecode` return
/// passes `FrameOutcome` in two registers (`size_of::<FrameOutcome>() <= 24`)
/// instead of a 168-byte stack sret buffer.
pub(crate) enum FrameOutcome {
    Returned(Value),
    Yielded {
        value: Value,
        saved: Box<GenSaveState>,
    },
}

/// Outcome of a single event-loop step of a coroutine (issue #2281).
/// See [`Interpreter::coro_step`].
pub(crate) enum CoroStep {
    /// Coroutine suspended, yielding this value (the awaited Future).
    Yielded(Value),
    /// Coroutine completed, returning this value.
    Returned(Value),
}

/// Report every strong GC edge owned by a type-erased [`GeneratorCell`]
/// execution payload (`GeneratorFrame`, `AsyncGenASend`, `AnextAwaitable`).
///
/// Running frames (`GenDriving`) and unmigrated built-in iterator payloads
/// return [`pyrust_core::GcTraverse::Opaque`] so they stay conservatively
/// reachable.
pub(crate) fn generator_state_gc_traverse(
    state: &dyn std::any::Any,
    visitor: &mut pyrust_core::GcVisitor<'_>,
) -> pyrust_core::GcTraverse {
    if let Some(frame) = state.downcast_ref::<GeneratorFrame>() {
        let mut outcome = pyrust_core::GcTraverse::Complete;
        for reg in &frame.regs {
            if !reg.is_unset() {
                visitor.value(reg);
            }
        }
        for cell in &frame.cells {
            visitor.cell(cell);
        }
        for iter_state in frame.iters.iter().flatten() {
            outcome = outcome.combine(iter_state.gc_traverse(visitor));
        }
        if let Some(ret) = &frame.last_return_value {
            visitor.value(ret);
        }
        visitor.function(&frame.function);
        match frame.cold.try_borrow() {
            Ok(cold_opt) => {
                if let Some(cold) = cold_opt.as_deref() {
                    visitor.values(cold.handled_exc_slice.iter());
                    if let Some(active) = &cold.active_exception {
                        visitor.value(active);
                    }
                    for saved in &cold.exc_saved_active_slice {
                        if let Some(prev) = &saved.prev_active {
                            visitor.value(prev);
                        }
                    }
                    if let Some(fin) = &cold.asyncgen_finalizer {
                        visitor.value(fin);
                    }
                    if let Some(cache) = cold.frame_cache.as_deref() {
                        if let Some(traced) = &cache.traced_frame {
                            visitor.value(traced);
                        }
                        if let Some(locals) = &cache.persistent_function_locals {
                            visitor.dict(locals);
                        }
                        for key in &cache.function_local_names {
                            visitor.key(key);
                        }
                        if let Some(pending) = &cache.pending_catch_locals {
                            visitor.once_value_box(pending);
                        }
                        if let Some(spare) = &cache.spare_deferred_traceback {
                            visitor.value(spare);
                        }
                    }
                }
            }
            Err(_) => outcome = pyrust_core::GcTraverse::Opaque,
        }
        return outcome;
    }
    if state.is::<GenDriving>() {
        return pyrust_core::GcTraverse::Opaque;
    }
    if let Some(asend) = state.downcast_ref::<AsyncGenASend>() {
        visitor.generator(&asend.agen);
        if let Some(val) = &asend.send_value {
            visitor.value(val);
        }
        return if asend.throw_exc.is_some() {
            pyrust_core::GcTraverse::Opaque
        } else {
            pyrust_core::GcTraverse::Complete
        };
    }
    if let Some(anext) = state.downcast_ref::<AnextAwaitable>() {
        visitor.value(&anext.wrapped);
        visitor.value(&anext.default_value);
        return pyrust_core::GcTraverse::Complete;
    }
    pyrust_core::GcTraverse::Opaque
}

/// Break strong references owned by a suspended [`GeneratorCell`] payload
/// (`gen_clear` equivalent, U14c). Running frames (`GenDriving`) are left
/// untouched; values are detached under `try_borrow_mut` and dropped after
/// releasing the `RefCell` borrow.
pub(crate) fn generator_state_gc_clear(cell: &std::cell::RefCell<Box<dyn std::any::Any>>) {
    let detached: Box<dyn std::any::Any> = {
        let Ok(mut borrow) = cell.try_borrow_mut() else {
            return;
        };
        let state: &mut dyn std::any::Any = &mut **borrow;
        if let Some(frame) = state.downcast_mut::<GeneratorFrame>() {
            let regs = std::mem::take(&mut frame.regs);
            let cells = std::mem::take(&mut frame.cells);
            let iters = std::mem::take(&mut frame.iters);
            let ret = frame.last_return_value.take();
            let cold = frame
                .cold
                .try_borrow_mut()
                .ok()
                .and_then(|mut opt| opt.take());
            Box::new((regs, cells, iters, ret, cold))
        } else if let Some(asend) = state.downcast_mut::<AsyncGenASend>() {
            let send_val = asend.send_value.take();
            let throw_exc = asend.throw_exc.take();
            Box::new((send_val, throw_exc))
        } else if let Some(anext) = state.downcast_mut::<AnextAwaitable>() {
            let wrapped = std::mem::replace(&mut anext.wrapped, Value::none());
            let default_value = std::mem::replace(&mut anext.default_value, Value::none());
            Box::new((wrapped, default_value))
        } else {
            return;
        }
    };
    drop(detached);
}

/// PEP 442 finalization claim for a [`GeneratorCell`] payload found in cyclic
/// garbage (U14d): when the suspended frame would run code if finalized
/// (`try`/`finally`, `yield from`, or an asyncgen finalizer hook, see
/// [`GeneratorFrame::needs_finalization`]), mark it finalized — so neither a
/// later collection nor its eventual drop finalizes it again — and return
/// `true` for the collector to hand it to the interpreter's finalizer.
pub(crate) fn generator_state_claim_finalization(
    cell: &std::cell::RefCell<Box<dyn std::any::Any>>,
) -> bool {
    let Ok(mut state) = cell.try_borrow_mut() else {
        return false;
    };
    let Some(frame) = state.downcast_mut::<GeneratorFrame>() else {
        return false;
    };
    if frame.cold.try_borrow().is_err() || !frame.needs_finalization() {
        return false;
    }
    frame.finalized = true;
    true
}

/// Bundle `(traverse, clear, claim_finalization)` hooks for
/// [`pyrust_core::install_generator_gc_hooks`].
pub(crate) fn generator_state_gc_hooks() -> pyrust_core::GeneratorGcHooks {
    (
        generator_state_gc_traverse,
        generator_state_gc_clear,
        generator_state_claim_finalization,
    )
}
