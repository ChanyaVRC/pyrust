// VM trampoline entry/exit, generator-drive switch-back, and cold error
// dispatch helpers. Included by `vm/execute.rs` so they share the private VM
// scope and remain guarded by every VM-loop ownership invariant.

/// Result of the execution-free plain `Insn::Call` callee probe.
enum PlainCallProbe {
    Fast(BuiltinVectorcallDispatch),
    Slow {
        function: Value,
        cache_probe: BuiltinCallProbe,
    },
}

/// Outcome of attempting to enter the in-loop call trampoline (#2234 / #2345).
enum TrampEnter<T> {
    /// Active frame switched to the callee; caller should `continue 'vm`.
    Entered,
    /// Trampoline gate declined; caller falls back to the native call path.
    Fallback(T),
    /// Recursion limit reached inside the gate; caller unwinds directly.
    UnwindErr(PyError),
    /// Argument register read failed; caller routes through `vm_try!`.
    VmErr(PyError),
}

/// Fixed register-slot capacity reserved once on `Interpreter::tramp_arena`
/// (16 Ki Values = 128 KiB). Never grown afterwards so live `RegSlice` and
/// `VmFrameView::regs_ptr` pointers across nested VM entries stay strictly stable
/// (#2234 / #3159).
const TRAMP_ARENA_CAPACITY: usize = 16 * 1024;

/// Whether a call supplying `nsupplied < trampoline_arity` positional arguments
/// can bind every omitted trailing parameter from its compile-time default
/// (#3381).
///
/// Also rejects trampoline-ineligible callees (whose `trampoline_arity` is the
/// `u16::MAX` sentinel, so any shorter call looks "under-supplied").
///
/// Out of line and cold: exact-arity calls never reach it. A per-object
/// `f.__defaults__` / `del f.__defaults__` override realigns or removes the
/// defaults, so those functions decline and take the canonical binder, which
/// raises the exact CPython `TypeError` on a shortfall.
#[cold]
#[inline(never)]
fn vm_tramp_omitted_defaults_ok(f: &pyrust_core::UserFunction, nsupplied: usize) -> bool {
    f.trampoline_arity.get() < pyrust_core::UserFunction::TRAMPOLINE_PLAIN_LIMIT
        && f.defaults_override.borrow().is_none()
        && nsupplied <= f.params.len()
        && (nsupplied..f.params.len()).all(|i| f.params.has_default_at(i))
}

/// Cheap bound-method pre-check: can a call supplying `nsupplied` positional
/// arguments (receiver included) possibly enter the plain positional trampoline
/// of a callee with the precomputed `trampoline_arity`? True for an exact-arity
/// plain call or an under-supplied plain call (whose omitted defaults are
/// validated by [`vm_tramp_omitted_defaults_ok`]); false for `*args`-only
/// (`TRAMPOLINE_VARARGS_FLAG`, handled directly by `vm_tramp_try_variadic`'s
/// fast lane) and `TRAMPOLINE_INELIGIBLE` callees (#3421, #4144).
///
/// Exact plain arity short-circuits on one integer compare, so it costs the
/// same as the strict equality it replaces.
#[inline(always)]
fn vm_tramp_arity_may_fit(trampoline_arity: u16, nsupplied: usize) -> bool {
    let arity = trampoline_arity as usize;
    arity == nsupplied
        || (arity > nsupplied
            && trampoline_arity < pyrust_core::UserFunction::TRAMPOLINE_PLAIN_LIMIT)
}

/// Write omitted trailing default parameters directly into uninitialized
/// `tramp_arena` spare capacity (`dst[nsupplied..arity]`), avoiding both an
/// upfront `Value::unset()` fill and per-slot `Drop` of `Value::unset()`
/// (#4144).
///
/// # Safety
/// `dst.add(nsupplied..arity)` must point to valid writable uninitialized
/// memory, and `f.params[nsupplied..arity]` must all have `default.is_some()`
/// (already validated before calling).
#[cold]
#[inline(never)]
unsafe fn vm_tramp_write_omitted_defaults_uninit(
    dst: *mut Value,
    f: &pyrust_core::UserFunction,
    nsupplied: usize,
    arity: usize,
) {
    for i in nsupplied..arity {
        let default = f
            .params
            .default_at(i)
            .expect("omitted default validated before trampoline bind");
        // SAFETY: caller guarantees `dst.add(i)` is valid uninit spare capacity.
        unsafe {
            dst.add(i).write(default.clone());
        }
    }
}

/// Cold diagnostic helper: drop the `written` values already placed into
/// uninitialized `tramp_arena` spare capacity at `dst[0..written]` and return
/// the exact `vm_read` error for the unset register `bad_reg` (#4144).
///
/// # Safety
/// `dst[0..written]` must be valid initialized `Value`s.
#[cold]
#[inline(never)]
unsafe fn vm_tramp_cleanup_unset_arg(
    dst: *mut Value,
    written: usize,
    regs: &[Value],
    bad_reg: u32,
    num_locals: u32,
) -> PyError {
    for j in 0..written {
        // SAFETY: caller guarantees `dst.add(j)` was initialized before bailing out.
        unsafe {
            std::ptr::drop_in_place(dst.add(j));
        }
    }
    vm_read(regs, bad_reg, num_locals).expect_err("unset argument register must fail vm_read")
}

/// Cold diagnostic helper: locate the first unset argument register in
/// `base..base + count` and produce the exact `vm_read` error (#4144).
#[cold]
#[inline(never)]
fn vm_tramp_unset_arg_err(regs: &[Value], base: u32, count: usize, num_locals: u32) -> PyError {
    for i in 0..count {
        if let Err(err) = vm_read(regs, base + i as u32, num_locals) {
            return err;
        }
    }
    unreachable!("vm_tramp_unset_arg_err called without an unset argument register")
}

/// One-time cold allocation of the fixed-capacity `tramp_arena` buffer (#4144).
#[cold]
#[inline(never)]
fn vm_tramp_arena_init(tramp_arena: &mut Vec<Value>) {
    debug_assert!(tramp_arena.is_empty());
    tramp_arena.reserve_exact(TRAMP_ARENA_CAPACITY);
}

/// Borrow `&crate::bytecode::FnCode` directly out of `UserFunction::precompiled_code`
/// without invoking `<dyn Any>::type_id()` (#4167).
///
/// Every `Some` value stored in `UserFunction::precompiled_code` across the
/// workspace is an `Rc<crate::bytecode::FnCode>` (enforced by `debug_assert!`).
#[inline(always)]
fn vm_precompiled_fn_code(f: &pyrust_core::UserFunction) -> Option<&crate::bytecode::FnCode> {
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

/// Gate check shared by plain-function and bound-method trampolining (#2234 / #2345 / #3159).
///
/// Uses the precomputed `UserFunction::trampoline_arity` sentinel so callee
/// eligibility (`Regular`, no variadic/keyword-only parameters, and plain
/// handler-free/own-cell-free bytecode) reduces to a single integer comparison
/// for an exact-arity call. A callee that declares names `global` is eligible
/// (#3423): the committed frame runs under the callee's own defining env and
/// function frame view, so its global reads and writes target the callee's
/// module even when the caller lives in another one. A call omitting trailing
/// defaulted parameters (`nsupplied < trampoline_arity`) additionally
/// consults the cold [`vm_tramp_omitted_defaults_ok`] (#3381); too many
/// arguments always decline. Then verifies that the fixed-capacity
/// `tramp_arena` has room for the callee's registers plus `extra_slots` hidden
/// slots above them (the constructor trampoline's instance slot, #3567)
/// without reallocating (which would dangle live `RegSlice`s).
///
/// A caller inside a zero-cost-table `try:` is eligible (#3571): an error
/// escaping the callee is dispatched to the caller's handler by
/// [`Interpreter::vm_unwind_error`] once it has restored the caller. Only a
/// live *dynamic* handler stack declines. It exists solely for the
/// conservative `SetupExcept` fallback stream (`exc_table` empty), and every
/// trampolined callee has an empty table, so its in-frame error dispatch would
/// pop the caller's dynamic handlers.
#[inline(always)]
fn vm_tramp_check_gate<'a>(
    f: &'a pyrust_core::UserFunction,
    exc_handlers: &ExcHandlersBuf,
    nsupplied: usize,
    extra_slots: usize,
    tramp_arena: &mut Vec<Value>,
) -> Option<(&'a crate::bytecode::FnCode, usize)> {
    let raw = f.trampoline_arity.get();
    let arity = raw as usize;
    if nsupplied != arity
        && (raw >= pyrust_core::UserFunction::TRAMPOLINE_PLAIN_LIMIT
            || nsupplied > arity
            || !vm_tramp_omitted_defaults_ok(f, nsupplied))
    {
        return None;
    }
    if !exc_handlers.is_empty() {
        return None;
    }
    // Borrow `FnCode` directly out of `f.precompiled_code` without cloning its
    // `Rc` or invoking `<dyn Any>::type_id()` (#2924 / #3159 / #4167).
    // `VmFrameView`'s `FrameOwner` keeps `f` (and its immutable
    // `precompiled_code`) alive until `vm_tramp_return` restores `code_ptr` and
    // pops the view.
    let callee_code = vm_precompiled_fn_code(f)?;
    debug_assert!(matches!(f.kind, pyrust_core::UserFunctionKind::Regular));
    debug_assert_eq!(f.params.len(), arity);
    debug_assert!(
        f.param_binds
            .iter()
            .enumerate()
            .all(|(i, b)| *b == pyrust_core::ParamBind::Reg(i as u32))
    );
    debug_assert!(arity <= callee_code.num_regs as usize);
    debug_assert!(
        !f.params
            .iter()
            .any(|p| p.is_args || p.is_kwargs || p.is_keyword_only)
    );
    debug_assert!(!callee_code.is_generator);
    debug_assert!(!callee_code.is_coroutine);
    debug_assert!(!callee_code.has_exc_handlers);
    debug_assert!(!callee_code.has_own_cells());
    let slots = callee_code.num_regs as usize + extra_slots;
    if tramp_arena.capacity() == 0 {
        vm_tramp_arena_init(tramp_arena);
    }
    let base = tramp_arena.len();
    if base
        .checked_add(slots)
        .is_none_or(|end| end > tramp_arena.capacity())
    {
        return None;
    }
    Some((callee_code, base))
}

/// Gate check for a keyword-plan trampoline entry (#3591), also shared by the
/// `*args` / `**kwargs` entries (#3637).
///
/// The callee shape was validated once when the call site's keyword plan was
/// built (`KwCallSimpleCache::trampoline`, or the existence of a
/// `KwCallVariadicCache`), and the plan binds every
/// parameter by index (keyword-only ones included), so only the per-call
/// conditions of [`vm_tramp_check_gate`] remain: no live dynamic handler
/// stack, precompiled bytecode, and room in the fixed-capacity arena for the
/// callee's registers plus `extra_slots` hidden ones above them.
#[inline(always)]
fn vm_tramp_kw_gate<'a>(
    f: &'a pyrust_core::UserFunction,
    exc_handlers: &ExcHandlersBuf,
    extra_slots: usize,
    tramp_arena: &mut Vec<Value>,
) -> Option<(&'a crate::bytecode::FnCode, usize)> {
    if !exc_handlers.is_empty() {
        return None;
    }
    let callee_code = vm_precompiled_fn_code(f)?;
    debug_assert!(matches!(f.kind, pyrust_core::UserFunctionKind::Regular));
    debug_assert!(!callee_code.is_generator);
    debug_assert!(!callee_code.is_coroutine);
    debug_assert!(!callee_code.has_exc_handlers);
    debug_assert!(!callee_code.has_own_cells());
    let base = vm_tramp_arena_reserve(callee_code.num_regs as usize + extra_slots, tramp_arena)?;
    Some((callee_code, base))
}

/// Bind `value` to parameter `pi` of a trampolined callee whose registers
/// start at `arena[base]`. Trampoline-eligible callees bind no parameter to a
/// cell; an unused parameter (`ParamBind::None`) drops the value.
#[inline(always)]
fn vm_tramp_bind_param(
    arena: &mut [Value],
    base: usize,
    f: &pyrust_core::UserFunction,
    pi: usize,
    value: Value,
) {
    if let pyrust_core::ParamBind::Reg(r) = f.param_binds[pi] {
        arena[base + r as usize] = value;
    }
}

/// The `*args` tuple of a trampolined variadic call (#3637, #4144): the shared
/// empty singleton or inline storage up to three elements, moving owned items
/// directly into `SmallTuple2`/`SmallTuple3` without a second clone.
#[inline]
fn vm_tramp_star_tuple(mut items: smallvec::SmallVec<[Value; 4]>) -> Value {
    match items.len() {
        0 => Value::tuple_from_slice(&[]),
        1 => Value::tuple_from_slice(&items),
        2 => {
            let b = items.pop().unwrap();
            let a = items.pop().unwrap();
            Value::tuple_pair(a, b)
        }
        3 => {
            let c = items.pop().unwrap();
            let b = items.pop().unwrap();
            let a = items.pop().unwrap();
            Value::tuple_triple(a, b, c)
        }
        _ => Value::tuple(items.into_vec()),
    }
}

/// A fresh, empty `**kwargs` dict for a positional call into a `**kwargs`
/// callee (#3637), reusing a recycled dict body when one is parked (#3589).
/// Every call gets its own dict, so a callee mutating it never leaks state
/// into the next call.
#[inline]
fn vm_tramp_empty_kwargs() -> Value {
    match Value::dict_presized_with(0, true, |_| Ok::<(), std::convert::Infallible>(())) {
        Ok(dict) => dict,
        Err(never) => match never {},
    }
}

/// Base index of a fresh `slots`-register window on the fixed-capacity
/// `tramp_arena`, or `None` when it would not fit without reallocating
/// (which would dangle live `RegSlice`s).
#[inline(always)]
fn vm_tramp_arena_reserve(slots: usize, tramp_arena: &mut Vec<Value>) -> Option<usize> {
    if tramp_arena.capacity() == 0 {
        vm_tramp_arena_init(tramp_arena);
    }
    let base = tramp_arena.len();
    if base
        .checked_add(slots)
        .is_none_or(|end| end > tramp_arena.capacity())
    {
        return None;
    }
    Some(base)
}

/// Whether `code`'s zero-cost exception table covers the instruction at
/// `insn_pc` with a handler (#3571).
///
/// Used on cold error paths to decide whether an error raised at a call
/// instruction belongs to the calling frame's own handler: a trampolined call
/// from inside a `try:` (an error unwinding out of its callee, or the
/// recursion limit hit while entering it) is caught right there, exactly as
/// the native call path would catch it.
#[inline]
fn vm_exc_table_covers(code: &crate::bytecode::FnCode, insn_pc: usize) -> bool {
    code.has_exc_handlers
        && code
            .exc_table
            .get(insn_pc)
            .is_some_and(|&t| t != crate::bytecode::EXC_NO_HANDLER)
}

impl Interpreter {
    /// Cold helper for cross-module trampoline calls (`!Rc::ptr_eq(&self.env, &callee_env)`):
    /// keeps `Rc::clone` out of the inlined `vm_tramp_commit_frame` fast path (#4208).
    #[cold]
    #[inline(never)]
    fn vm_tramp_swap_env(&mut self, callee_env: &pyrust_core::EnvRef) -> pyrust_core::EnvRef {
        std::mem::replace(&mut self.env, Rc::clone(callee_env))
    }

    /// Finalize a call-trampoline frame switch after parameters have been bound
    /// into `self.tramp_arena[base .. base + num_regs]`.
    #[allow(clippy::too_many_arguments)]
    #[inline(always)]
    fn vm_tramp_commit_frame(
        &mut self,
        dst: u32,
        base: usize,
        num_regs: usize,
        callee_code_ptr: *const crate::bytecode::FnCode,
        callee_num_locals: u32,
        callee_num_iters: u8,
        callee_is_class_method: bool,
        view_fn: Rc<pyrust_core::UserFunction>,
        depth_guard: CallDepthGuard,
        memo_key: Option<MemoKey>,
        st: &mut UnwindState,
    ) {
        // SAFETY: `base + num_regs <= capacity` was verified by the gate, so
        // no reallocation occurred and the pointer stays valid until this
        // frame's `truncate` on return.
        let new_ptr = unsafe { self.tramp_arena.as_mut_ptr().add(base) };
        // Claim only after every gate and register read succeeded. A same-key
        // recursive miss gets no second owner but still enters the trampoline.
        let memo_key = memo_key
            .and_then(|key| self.claim_memoized_call(key))
            .map(Box::new);
        let saved_env = if Rc::ptr_eq(&self.env, &view_fn.env) {
            None
        } else {
            Some(self.vm_tramp_swap_env(&view_fn.env))
        };
        // Freevar-only closures (`own_cell_count == 0`) borrow `f.closure_cells`
        // directly with zero allocation; `VmFrameView`'s `FrameOwner` keeps `f`
        // alive until return restores `saved_cells` (#452 / #2348 / #3159).
        let callee_cells = CellSlice::from_slice(&view_fn.closure_cells);
        let new_regs = unsafe { RegSlice::from_raw(new_ptr, num_regs) };
        // Reserve both slots up front and write every field directly into spare
        // capacity so neither the 88 B `TrampFrame` nor the 48 B `VmFrameView`
        // passes through a stack temporary / out-of-line `memcpy` (#4028, #4144).
        // `tramp_frame_fields` enforces exhaustiveness at compile time.
        self.tramp_stack.reserve(1);
        self.vm_frame_views.reserve(1);
        // SAFETY: `reserve(1)` guarantees spare capacity at `len()`. Every field
        // of both structs is initialized before `set_len(len + 1)` publishes it.
        unsafe {
            use std::ptr::addr_of_mut;
            let len = self.tramp_stack.len();
            let frame = self.tramp_stack.as_mut_ptr().add(len);
            addr_of_mut!((*frame)._depth_guard).write(depth_guard);
            addr_of_mut!((*frame).saved_regs).write(std::mem::replace(st.regs, new_regs));
            addr_of_mut!((*frame).saved_cells).write(*st.cells);
            addr_of_mut!((*frame).saved_pc).write(*st.pc);
            addr_of_mut!((*frame).dst).write(dst);
            addr_of_mut!((*frame).saved_base).write(*st.tramp_active_base);
            addr_of_mut!((*frame).saved_code_ptr).write(*st.code_ptr);
            addr_of_mut!((*frame).saved_num_locals).write(*st.num_locals);
            addr_of_mut!((*frame).saved_env).write(saved_env);
            addr_of_mut!((*frame).memo_key).write(memo_key);
            addr_of_mut!((*frame).parked_iter_slots).write(NO_PARKED_ITER_SLOTS);
            self.tramp_stack.set_len(len + 1);

            // Publish a frame view so `locals()` / `sys._getframe()` / tracebacks
            // observe this trampolined frame like a natively-called one.
            let vlen = self.vm_frame_views.len();
            let view = self.vm_frame_views.as_mut_ptr().add(vlen);
            let owner = if callee_is_class_method {
                crate::interpreter::FrameOwner::ClassMethod(view_fn)
            } else {
                crate::interpreter::FrameOwner::Function(view_fn)
            };
            addr_of_mut!((*view).regs_ptr).write(std::ptr::NonNull::new_unchecked(new_ptr));
            addr_of_mut!((*view).regs_len).write(num_regs);
            addr_of_mut!((*view).cells).write(callee_cells);
            addr_of_mut!((*view).owner).write(owner);
            self.vm_frame_views.set_len(vlen + 1);
        }
        *st.tramp_active_base = base;
        *st.code_ptr = callee_code_ptr;
        *st.num_locals = callee_num_locals;
        *st.cells = callee_cells;
        *st.pc = 0;
        // Last, so no frame state is live across the out-of-line call and the
        // loop-free path keeps just this test.
        if callee_num_iters != 0 {
            self.vm_tramp_park_iter_slots(callee_num_iters as usize, st.iters, st.iter_next_cache);
        }
    }

    /// Cold side-stack park for a caller's non-empty `iter_next_cache` (#4167).
    #[cold]
    #[inline(never)]
    fn vm_tramp_park_iter_cache(handle: u32, iter_next_cache: &mut IterCacheBuf) {
        let cache = std::mem::take(iter_next_cache);
        PARKED_TRAMP_ITER_CACHES.with_borrow_mut(|stack| {
            stack.push((handle, cache));
        });
    }

    /// Cold side-stack restore for a caller's non-empty `iter_next_cache` (#4167).
    #[cold]
    #[inline(never)]
    fn vm_tramp_unpark_iter_cache(handle: u32, iter_next_cache: &mut IterCacheBuf) {
        let parked = PARKED_TRAMP_ITER_CACHES.with_borrow_mut(|stack| {
            while stack.last().is_some_and(|(h, _)| *h > handle) {
                stack.pop();
            }
            if stack.last().is_some_and(|(h, _)| *h == handle) {
                stack.pop().map(|(_, cache)| cache)
            } else {
                None
            }
        });
        if let Some(cache) = parked {
            *iter_next_cache = cache;
        }
    }

    /// Give the callee just entered, which contains `for` loops, its own
    /// iterator slots, parking the caller's `ItersBuf` directly on
    /// `self.parked_iter_slots` (zero TLS lookup, zero `RefCell` borrow, and
    /// skipping the 40 B `iter_next_cache` swap when empty, #3377 / #4167).
    ///
    /// Out of line so the inlined trampoline entries keep only a
    /// `num_iters == 0` test on the loop-free path.
    #[inline(never)]
    fn vm_tramp_park_iter_slots(
        &mut self,
        num_iters: usize,
        iters: &mut ItersBuf,
        iter_next_cache: &mut IterCacheBuf,
    ) {
        let fresh = if num_iters == 1 {
            let mut buf = ItersBuf::new();
            buf.push(None);
            buf
        } else {
            smallvec::smallvec![None; num_iters]
        };
        let prev_iters = std::mem::replace(iters, fresh);
        let idx = self.cold.parked_iter_slots.len();
        debug_assert!(idx <= PARKED_ITER_HANDLE_MASK as usize);
        self.cold.parked_iter_slots.push(prev_iters);
        let mut handle = idx as u32;
        if !iter_next_cache.is_empty() {
            Self::vm_tramp_park_iter_cache(handle, iter_next_cache);
            handle |= PARKED_ITER_HAS_CACHE;
        }
        if let Some(frame) = self.tramp_stack.last_mut() {
            frame.parked_iter_slots = handle;
        }
    }

    /// Hand the live iterator slots back to the caller of a returning or
    /// unwinding trampolined callee that parked them under `handle` (#3377 /
    /// #4167).
    ///
    /// Assigning over `iters` drops whatever the callee still had in flight
    /// deterministically before truncating its registers.
    #[inline(never)]
    fn vm_tramp_unpark_iter_slots(
        &mut self,
        handle: u32,
        iters: &mut ItersBuf,
        iter_next_cache: &mut IterCacheBuf,
    ) {
        let idx = (handle & PARKED_ITER_HANDLE_MASK) as usize;
        // Frames nest strictly, so this call's entry is almost always the top
        // one; truncate only when a prior Rust panic abandoned deeper entries.
        if self.cold.parked_iter_slots.len() != idx + 1 {
            self.cold.parked_iter_slots.truncate(idx + 1);
        }
        debug_assert_eq!(self.cold.parked_iter_slots.len(), idx + 1);
        if let Some(parked_iters) = self.cold.parked_iter_slots.pop() {
            *iters = parked_iters;
        }
        if handle & PARKED_ITER_HAS_CACHE != 0 {
            Self::vm_tramp_unpark_iter_cache(idx as u32, iter_next_cache);
        } else if !iter_next_cache.is_empty() {
            iter_next_cache.clear();
        }
    }

    /// Direct owned-`Rc<UserFunction>` trampoline entry used by `Insn::Call`
    /// (#2924, #4144): moves `func` into `VmFrameView` without cloning a second
    /// `Rc`, validates and writes positional args in a single pass directly into
    /// uninitialized `tramp_arena` spare capacity (zero `extend_unset` overwrite,
    /// zero `Drop` of `Value::unset()`, zero `param_binds` lookup), or hands
    /// `func` back on gate rejection.
    #[inline(always)]
    fn vm_tramp_try_user_fn(
        &mut self,
        func_reg: u32,
        argc: u8,
        func: Rc<pyrust_core::UserFunction>,
        st: &mut UnwindState,
    ) -> Result<TrampEnter<Rc<pyrust_core::UserFunction>>> {
        if self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS != 0 {
            return Ok(TrampEnter::Fallback(func));
        }
        let Some((callee_code, base)) = vm_tramp_check_gate(
            &func,
            st.exc_handlers,
            argc as usize,
            0,
            &mut self.tramp_arena,
        ) else {
            return Ok(TrampEnter::Fallback(func));
        };
        let num_regs = callee_code.num_regs as usize;
        let callee_num_locals = callee_code.num_locals;
        let callee_num_iters = callee_code.num_iters;
        let callee_is_class_method = callee_code.is_class_method;
        let callee_code_ptr: *const crate::bytecode::FnCode = callee_code;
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
        // `arity <= num_regs`, and `param_binds[0..arity] == Reg(0..arity)`.
        unsafe {
            let dst = self.tramp_arena.as_mut_ptr().add(base);
            if nparams != 0 {
                let start = func_reg as usize + 1;
                let args_slice = &(**st.regs)[start..start + nparams];
                for (i, arg) in args_slice.iter().enumerate() {
                    if arg.is_unset() {
                        return Ok(TrampEnter::VmErr(vm_tramp_cleanup_unset_arg(
                            dst,
                            i,
                            st.regs,
                            func_reg + 1 + i as u32,
                            *st.num_locals,
                        )));
                    }
                    dst.add(i).write(arg.clone_inline_fast());
                }
            }
            if nparams < arity {
                vm_tramp_write_omitted_defaults_uninit(dst, &func, nparams, arity);
            }
            for i in arity..num_regs {
                dst.add(i).write(Value::unset());
            }
            self.tramp_arena.set_len(base + num_regs);
        }
        if let Some(slot) = func.self_bind {
            self.tramp_arena[base + slot as usize] = Value::user_function(Rc::clone(&func));
        }
        self.vm_tramp_commit_frame(
            func_reg,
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

    /// Plain-call trampoline entry (`Insn::CallMemo`).
    #[inline(always)]
    fn vm_tramp_try_plain(
        &mut self,
        func_reg: u32,
        argc: u8,
        func_val: &Value,
        memo_key: Option<MemoKey>,
        st: &mut UnwindState,
    ) -> Result<TrampEnter<()>> {
        if self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS != 0 {
            return Ok(TrampEnter::Fallback(()));
        }
        let ValueKind::UserFunction(f) = func_val.kind() else {
            return Ok(TrampEnter::Fallback(()));
        };
        let Some((callee_code, base)) =
            vm_tramp_check_gate(f, st.exc_handlers, argc as usize, 0, &mut self.tramp_arena)
        else {
            return Ok(TrampEnter::Fallback(()));
        };
        let num_regs = callee_code.num_regs as usize;
        let callee_num_locals = callee_code.num_locals;
        let callee_num_iters = callee_code.num_iters;
        let callee_is_class_method = callee_code.is_class_method;
        let callee_code_ptr: *const crate::bytecode::FnCode = callee_code;
        // SAFETY: `st.call_depth_cell` was obtained from `call_depth_cell()` on
        // the current OS thread at `run_bytecode_inner_impl` entry.
        let Some(depth_guard) =
            (unsafe { CallDepthGuard::try_enter_with(st.call_depth_cell, max_call_depth(self)) })
        else {
            return Ok(TrampEnter::UnwindErr(self.recursion_limit_error()?));
        };
        let nparams = argc as usize;
        let arity = f.trampoline_arity.get() as usize;
        debug_assert_eq!(self.tramp_arena.len(), base);
        // SAFETY: `vm_tramp_check_gate` verified `base + num_regs <= capacity`,
        // `arity <= num_regs`, and `param_binds[0..arity] == Reg(0..arity)`.
        unsafe {
            let dst = self.tramp_arena.as_mut_ptr().add(base);
            if nparams != 0 {
                let start = func_reg as usize + 1;
                let args_slice = &(**st.regs)[start..start + nparams];
                for (i, arg) in args_slice.iter().enumerate() {
                    if arg.is_unset() {
                        return Ok(TrampEnter::VmErr(vm_tramp_cleanup_unset_arg(
                            dst,
                            i,
                            st.regs,
                            func_reg + 1 + i as u32,
                            *st.num_locals,
                        )));
                    }
                    dst.add(i).write(arg.clone_inline_fast());
                }
            }
            if nparams < arity {
                vm_tramp_write_omitted_defaults_uninit(dst, f, nparams, arity);
            }
            for i in arity..num_regs {
                dst.add(i).write(Value::unset());
            }
            self.tramp_arena.set_len(base + num_regs);
        }
        if let Some(slot) = f.self_bind {
            self.tramp_arena[base + slot as usize] = func_val.clone();
        }
        self.vm_tramp_commit_frame(
            func_reg,
            base,
            num_regs,
            callee_code_ptr,
            callee_num_locals,
            callee_num_iters,
            callee_is_class_method,
            Rc::clone(f),
            depth_guard,
            memo_key,
            st,
        );
        Ok(TrampEnter::Entered)
    }

    /// Bound-method trampoline entry taking owned `Rc<UserFunction>` (#2345,
    /// #4144, #4167): moves `f` directly into `VmFrameView` without a second
    /// `Rc::clone`/`Rc::drop`, binds `recv` to param 0 (`self`) and
    /// `args_base .. args_base + argc` to params `1..=argc` directly into
    /// uninitialized `tramp_arena` spare capacity, and returns a trivial
    /// `TrampEnter<()>` on gate rejection so inlined callers in
    /// `run_bytecode_inner_impl` carry zero `Rc` fallback drop glue.
    #[allow(clippy::too_many_arguments)]
    #[inline(always)]
    fn vm_tramp_try_method_owned(
        &mut self,
        dst: u32,
        f: Rc<pyrust_core::UserFunction>,
        recv: Value,
        args_base: u32,
        argc: u8,
        st: &mut UnwindState,
    ) -> Result<TrampEnter<()>> {
        if self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS != 0 {
            return Ok(TrampEnter::Fallback(()));
        }
        let Some((callee_code, base)) = vm_tramp_check_gate(
            &f,
            st.exc_handlers,
            (argc as usize) + 1,
            0,
            &mut self.tramp_arena,
        ) else {
            return Ok(TrampEnter::Fallback(()));
        };
        let num_regs = callee_code.num_regs as usize;
        let callee_num_locals = callee_code.num_locals;
        let callee_num_iters = callee_code.num_iters;
        let callee_is_class_method = callee_code.is_class_method;
        let callee_code_ptr: *const crate::bytecode::FnCode = callee_code;
        // SAFETY: `st.call_depth_cell` was installed from
        // `call_depth_cell()` on the current OS thread at `run_bytecode_inner`.
        let Some(depth_guard) =
            (unsafe { CallDepthGuard::try_enter_with(st.call_depth_cell, max_call_depth(self)) })
        else {
            return Ok(TrampEnter::UnwindErr(self.recursion_limit_error()?));
        };
        let nsupplied = (argc as usize) + 1;
        let arity = f.trampoline_arity.get() as usize;
        debug_assert_eq!(self.tramp_arena.len(), base);
        // SAFETY: `vm_tramp_check_gate` verified `base + num_regs <= capacity`,
        // `arity <= num_regs`, and `param_binds[0..arity] == Reg(0..arity)`.
        unsafe {
            let dst_ptr = self.tramp_arena.as_mut_ptr().add(base);
            dst_ptr.write(recv);
            if argc != 0 {
                let start = args_base as usize;
                let args_slice = &(**st.regs)[start..start + argc as usize];
                for (i, arg) in args_slice.iter().enumerate() {
                    if arg.is_unset() {
                        return Ok(TrampEnter::VmErr(vm_tramp_cleanup_unset_arg(
                            dst_ptr,
                            1 + i,
                            st.regs,
                            args_base + i as u32,
                            *st.num_locals,
                        )));
                    }
                    dst_ptr.add(1 + i).write(arg.clone());
                }
            }
            if nsupplied < arity {
                vm_tramp_write_omitted_defaults_uninit(dst_ptr, &f, nsupplied, arity);
            }
            for i in arity..num_regs {
                dst_ptr.add(i).write(Value::unset());
            }
            self.tramp_arena.set_len(base + num_regs);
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

    /// Borrowed-`&Rc<UserFunction>` convenience wrapper around
    /// [`Self::vm_tramp_try_method_owned`] for callers that do not own `f`.
    #[allow(clippy::too_many_arguments)]
    #[inline(always)]
    fn vm_tramp_try_method(
        &mut self,
        dst: u32,
        f: &Rc<pyrust_core::UserFunction>,
        recv: Value,
        args_base: u32,
        argc: u8,
        st: &mut UnwindState,
    ) -> Result<TrampEnter<()>> {
        self.vm_tramp_try_method_owned(dst, Rc::clone(f), recv, args_base, argc, st)
    }

    /// Cold fallback when [`Self::vm_tramp_try_method_owned`] declined a cached
    /// plain `@property` getter in `Insn::GetAttr` (hooks armed, dynamic
    /// `exc_handlers`, `tramp_arena` full, or `__defaults__` override, #4216).
    #[cold]
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn vm_exec_get_attr_property_fallback(
        &mut self,
        regs: &mut RegSlice,
        code: &crate::bytecode::FnCode,
        pc: usize,
        dst: crate::bytecode::Reg,
        obj: crate::bytecode::Reg,
        name_idx: u16,
        num_locals: crate::bytecode::Reg,
    ) -> Result<()> {
        self.exec_get_attr(regs, code, pc, dst, obj, name_idx, num_locals)
    }

    /// Out-of-line entry for `CallFastCallee::BoundMethod` in `Insn::Call`
    /// (#4167, #4208, #4216): borrows `(function, receiver_value)` directly via
    /// [`Value::bound_method_parts`], validates hooks and the trampoline gate
    /// before cloning, writes `receiver_value.clone()` (single non-atomic
    /// `OpaqueSlot::strong += 1`, zero `POOL_OPAQUE` allocation, zero 9-tuple
    /// stack staging) and positional args straight into uninitialized
    /// `tramp_arena` spare capacity, and outlines variadic / hooks-armed /
    /// generic fallbacks into a `#[cold]` helper.
    #[inline(never)]
    fn vm_exec_bound_method_call(
        &mut self,
        code: &crate::bytecode::FnCode,
        func_reg: u32,
        argc: u8,
        st: &mut UnwindState,
    ) -> Result<TrampEnter<()>> {
        if self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS != 0 || !st.exc_handlers.is_empty() {
            return self.vm_exec_bound_method_call_slow(code, func_reg, argc, st);
        }
        let nsupplied = (argc as usize) + 1;
        let Some((function, recv_val)) = st.regs[func_reg as usize].bound_method_parts() else {
            return self.vm_exec_bound_method_call_slow(code, func_reg, argc, st);
        };
        if function.self_bind.is_some() {
            return self.vm_exec_bound_method_call_slow(code, func_reg, argc, st);
        }
        let Some((callee_code, base)) = vm_tramp_check_gate(
            function,
            st.exc_handlers,
            nsupplied,
            0,
            &mut self.tramp_arena,
        ) else {
            return self.vm_exec_bound_method_call_slow(code, func_reg, argc, st);
        };
        let num_regs = callee_code.num_regs as usize;
        let callee_num_locals = callee_code.num_locals;
        let callee_num_iters = callee_code.num_iters;
        let callee_is_class_method = callee_code.is_class_method;
        let callee_code_ptr: *const crate::bytecode::FnCode = callee_code;
        let arity = function.trampoline_arity.get() as usize;
        // SAFETY: `st.call_depth_cell` was installed from
        // `call_depth_cell()` on the current OS thread at
        // `run_bytecode_inner`.
        let Some(depth_guard) =
            (unsafe { CallDepthGuard::try_enter_with(st.call_depth_cell, max_call_depth(self)) })
        else {
            return Ok(TrampEnter::UnwindErr(self.recursion_limit_error()?));
        };
        debug_assert_eq!(self.tramp_arena.len(), base);
        // SAFETY: `vm_tramp_check_gate` verified `base + num_regs <= capacity`,
        // `arity <= num_regs`, and `param_binds[0..arity] == Reg(0..arity)`.
        unsafe {
            let dst_ptr = self.tramp_arena.as_mut_ptr().add(base);
            dst_ptr.write(recv_val.clone());
            if argc != 0 {
                let args_base = func_reg + 1;
                let start = args_base as usize;
                let args_slice = &(**st.regs)[start..start + argc as usize];
                for (i, arg) in args_slice.iter().enumerate() {
                    if arg.is_unset() {
                        return Ok(TrampEnter::VmErr(vm_tramp_cleanup_unset_arg(
                            dst_ptr,
                            1 + i,
                            st.regs,
                            args_base + i as u32,
                            *st.num_locals,
                        )));
                    }
                    dst_ptr.add(1 + i).write(arg.clone());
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
            func_reg,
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

    /// Cold fallback for [`Self::vm_exec_bound_method_call`] when hooks are
    /// armed, dynamic exception handlers are active, or the bound method is
    /// variadic / trampoline-ineligible (#4208).
    #[cold]
    #[inline(never)]
    fn vm_exec_bound_method_call_slow(
        &mut self,
        code: &crate::bytecode::FnCode,
        func_reg: u32,
        argc: u8,
        st: &mut UnwindState,
    ) -> Result<TrampEnter<()>> {
        let site_pc = *st.pc - 1;
        let func_val = st.regs[func_reg as usize].clone();
        if let Some((function, recv_val)) = func_val.bound_method_parts() {
            if Self::has_variadic_param(function) {
                let f = Rc::clone(function);
                let recv = recv_val.clone();
                match self.vm_tramp_try_variadic(
                    func_reg,
                    &f,
                    Some(recv),
                    func_reg + 1,
                    argc,
                    st,
                )? {
                    TrampEnter::Fallback(()) => {}
                    other => return Ok(other),
                }
            }
            if Self::is_varargs_positional_callee(function) {
                let f = Rc::clone(function);
                let recv = recv_val.clone();
                match self.call_varargs_positional_from_regs(
                    st.regs,
                    *st.num_locals,
                    func_reg,
                    argc,
                    &f,
                    Some(&recv),
                    code,
                    site_pc,
                ) {
                    Ok(v) => {
                        st.regs[func_reg as usize] = v;
                        return Ok(TrampEnter::Fallback(()));
                    }
                    Err(e) => return Ok(TrampEnter::VmErr(e)),
                }
            }
        }
        match self.call_positional_cached(
            st.regs,
            *st.num_locals,
            func_reg,
            argc,
            func_val,
            code,
            site_pc,
            PositionalCallCacheProbe::Probed(BuiltinCallProbe::Uncacheable),
        ) {
            Ok(v) => {
                st.regs[func_reg as usize] = v;
                Ok(TrampEnter::Fallback(()))
            }
            Err(e) => Ok(TrampEnter::VmErr(e)),
        }
    }

    /// Fast positional variadic lane inside [`Self::vm_tramp_try_variadic`]
    /// (#4144, #4149): uses the precomputed `TRAMPOLINE_VARARGS_FLAG` /
    /// `TRAMPOLINE_VARKW_FLAG` tags to handle `def f(x, *a)`, `def f(x, **k)`,
    /// and `def f(x, *a, **k)` directly — skipping `variadic_trampoline_shape`,
    /// `params`/`param_binds` scans, double `precompiled_code` downcasts,
    /// `SmallVec` double-cloning, and `defaults_override` borrowing when
    /// `nsupplied >= nfixed`.
    #[allow(clippy::too_many_arguments)]
    #[inline(always)]
    fn vm_tramp_enter_varargs_fast(
        &mut self,
        dst: u32,
        f: &Rc<pyrust_core::UserFunction>,
        recv: Option<Value>,
        args_base: u32,
        argc: u8,
        raw_arity: u16,
        st: &mut UnwindState,
    ) -> Result<TrampEnter<()>> {
        let has_varargs = raw_arity & pyrust_core::UserFunction::TRAMPOLINE_VARARGS_FLAG != 0;
        let has_varkw = raw_arity & pyrust_core::UserFunction::TRAMPOLINE_VARKW_FLAG != 0;
        let nfixed = (raw_arity & pyrust_core::UserFunction::TRAMPOLINE_ARITY_MASK) as usize;
        let has_recv = recv.is_some();
        let nsupplied = (argc as usize) + usize::from(has_recv);
        if !has_varargs && nsupplied > nfixed {
            return Ok(TrampEnter::Fallback(()));
        }
        if nsupplied < nfixed
            && (f.defaults_override.borrow().is_some()
                || (nsupplied..nfixed).any(|i| !f.params.has_default_at(i)))
        {
            return Ok(TrampEnter::Fallback(()));
        }
        if !st.exc_handlers.is_empty() {
            return Ok(TrampEnter::Fallback(()));
        }
        let Some(callee_code) = vm_precompiled_fn_code(f) else {
            return Ok(TrampEnter::Fallback(()));
        };
        let next_slot = nfixed + usize::from(has_varargs) + usize::from(has_varkw);
        debug_assert!(matches!(f.kind, pyrust_core::UserFunctionKind::Regular));
        debug_assert_eq!(f.params.len(), next_slot);
        debug_assert!(!has_varargs || f.params[nfixed].is_args);
        debug_assert!(!has_varkw || f.params[nfixed + usize::from(has_varargs)].is_kwargs);
        debug_assert!(
            f.param_binds
                .iter()
                .enumerate()
                .all(|(i, b)| *b == pyrust_core::ParamBind::Reg(i as u32))
        );
        debug_assert!(next_slot <= callee_code.num_regs as usize);
        let num_regs = callee_code.num_regs as usize;
        let Some(base) = vm_tramp_arena_reserve(num_regs, &mut self.tramp_arena) else {
            return Ok(TrampEnter::Fallback(()));
        };
        let callee_num_locals = callee_code.num_locals;
        let callee_num_iters = callee_code.num_iters;
        let callee_is_class_method = callee_code.is_class_method;
        let callee_code_ptr: *const crate::bytecode::FnCode = callee_code;
        // SAFETY: `st.call_depth_cell` was obtained from `call_depth_cell()` on
        // the current OS thread at `run_bytecode_inner_impl` entry.
        let Some(depth_guard) =
            (unsafe { CallDepthGuard::try_enter_with(st.call_depth_cell, max_call_depth(self)) })
        else {
            return Ok(TrampEnter::UnwindErr(self.recursion_limit_error()?));
        };
        let args_slice: &[Value] = if argc == 0 {
            &[]
        } else {
            let start = args_base as usize;
            &(**st.regs)[start..start + argc as usize]
        };
        if args_slice.iter().any(Value::is_unset) {
            return Ok(TrampEnter::VmErr(vm_tramp_unset_arg_err(
                st.regs,
                args_base,
                argc as usize,
                *st.num_locals,
            )));
        }
        debug_assert_eq!(self.tramp_arena.len(), base);
        let kwargs_dict = has_varkw.then(vm_tramp_empty_kwargs);
        if let Some(recv) = recv {
            if nfixed > 0 {
                let fixed_from_args = (nfixed - 1).min(args_slice.len());
                let star_tuple = has_varargs.then(|| {
                    if args_slice.len() > nfixed - 1 {
                        Value::tuple_from_slice(&args_slice[nfixed - 1..])
                    } else {
                        Value::tuple_from_slice(&[])
                    }
                });
                // SAFETY: `base + num_regs <= capacity`, `next_slot <= num_regs`,
                // and `param_binds[0..next_slot] == Reg(0..next_slot)`.
                unsafe {
                    let dst_ptr = self.tramp_arena.as_mut_ptr().add(base);
                    dst_ptr.write(recv);
                    for (i, arg) in args_slice[..fixed_from_args].iter().enumerate() {
                        dst_ptr.add(1 + i).write(arg.clone());
                    }
                    if nsupplied < nfixed {
                        vm_tramp_write_omitted_defaults_uninit(dst_ptr, f, nsupplied, nfixed);
                    }
                    let mut tail = nfixed;
                    if let Some(star) = star_tuple {
                        dst_ptr.add(tail).write(star);
                        tail += 1;
                    }
                    if let Some(kw) = kwargs_dict {
                        dst_ptr.add(tail).write(kw);
                        tail += 1;
                    }
                    debug_assert_eq!(tail, next_slot);
                    for i in tail..num_regs {
                        dst_ptr.add(i).write(Value::unset());
                    }
                    self.tramp_arena.set_len(base + num_regs);
                }
            } else {
                // `recv.is_some()` and `nfixed == 0` implies `has_varargs`
                // because `!has_varargs && nsupplied > nfixed` returned above.
                debug_assert!(has_varargs);
                let star_tuple = match args_slice {
                    [] => Value::tuple_from_slice(std::slice::from_ref(&recv)),
                    [a] => Value::tuple_pair(recv, a.clone()),
                    [a, b] => Value::tuple_triple(recv, a.clone(), b.clone()),
                    _ => {
                        let mut items = Vec::with_capacity(1 + args_slice.len());
                        items.push(recv);
                        items.extend(args_slice.iter().cloned());
                        Value::tuple(items)
                    }
                };
                // SAFETY: `next_slot <= num_regs` and `param_binds[0..next_slot] == Reg(0..next_slot)`.
                unsafe {
                    let dst_ptr = self.tramp_arena.as_mut_ptr().add(base);
                    dst_ptr.write(star_tuple);
                    let mut tail = 1usize;
                    if let Some(kw) = kwargs_dict {
                        dst_ptr.add(tail).write(kw);
                        tail += 1;
                    }
                    debug_assert_eq!(tail, next_slot);
                    for i in tail..num_regs {
                        dst_ptr.add(i).write(Value::unset());
                    }
                    self.tramp_arena.set_len(base + num_regs);
                }
            }
        } else {
            let nbound = args_slice.len().min(nfixed);
            let star_tuple = has_varargs.then(|| {
                if args_slice.len() > nfixed {
                    Value::tuple_from_slice(&args_slice[nfixed..])
                } else {
                    Value::tuple_from_slice(&[])
                }
            });
            // SAFETY: `base + num_regs <= capacity`, `next_slot <= num_regs`,
            // and `param_binds[0..next_slot] == Reg(0..next_slot)`.
            unsafe {
                let dst_ptr = self.tramp_arena.as_mut_ptr().add(base);
                for (i, arg) in args_slice[..nbound].iter().enumerate() {
                    dst_ptr.add(i).write(arg.clone());
                }
                if args_slice.len() < nfixed {
                    vm_tramp_write_omitted_defaults_uninit(dst_ptr, f, args_slice.len(), nfixed);
                }
                let mut tail = nfixed;
                if let Some(star) = star_tuple {
                    dst_ptr.add(tail).write(star);
                    tail += 1;
                }
                if let Some(kw) = kwargs_dict {
                    dst_ptr.add(tail).write(kw);
                    tail += 1;
                }
                debug_assert_eq!(tail, next_slot);
                for i in tail..num_regs {
                    dst_ptr.add(i).write(Value::unset());
                }
                self.tramp_arena.set_len(base + num_regs);
            }
        }
        if let Some(slot) = f.self_bind {
            self.tramp_arena[base + slot as usize] = Value::user_function(Rc::clone(f));
        }
        self.vm_tramp_commit_frame(
            dst,
            base,
            num_regs,
            callee_code_ptr,
            callee_num_locals,
            callee_num_iters,
            callee_is_class_method,
            Rc::clone(f),
            depth_guard,
            None,
            st,
        );
        Ok(TrampEnter::Entered)
    }

    /// Fast positional variadic lane for fused `Insn::CallReg` (`argc <= 2`,
    /// contiguous OR non-contiguous `(arg0, arg1)`, #4229).
    ///
    /// Mirrors [`Self::vm_tramp_enter_varargs_fast`], accepting owned
    /// `Rc<UserFunction>` so `vm_exec_call_reg` performs a single `Rc::clone`
    /// and zero `SmallVec` / `extend_unset` / `variadic_trampoline_shape` /
    /// `defaults_override` overhead on `fva(i, i)` and `fvk(i, i)`.
    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    fn vm_tramp_enter_varargs_fast_reg(
        &mut self,
        dst: u32,
        f: Rc<pyrust_core::UserFunction>,
        recv: Option<Value>,
        arg0: u32,
        arg1: u32,
        argc: u8,
        raw_arity: u16,
        st: &mut UnwindState,
    ) -> Result<TrampEnter<(Rc<pyrust_core::UserFunction>, Option<Value>)>> {
        debug_assert!(argc <= 2);
        if self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS != 0 {
            return Ok(TrampEnter::Fallback((f, recv)));
        }
        let has_varargs = raw_arity & pyrust_core::UserFunction::TRAMPOLINE_VARARGS_FLAG != 0;
        let has_varkw = raw_arity & pyrust_core::UserFunction::TRAMPOLINE_VARKW_FLAG != 0;
        let nfixed = (raw_arity & pyrust_core::UserFunction::TRAMPOLINE_ARITY_MASK) as usize;
        let has_recv = recv.is_some();
        let nsupplied = (argc as usize) + usize::from(has_recv);
        if !has_varargs && nsupplied > nfixed {
            return Ok(TrampEnter::Fallback((f, recv)));
        }
        if nsupplied < nfixed
            && (f.defaults_override.borrow().is_some()
                || (nsupplied..nfixed).any(|i| !f.params.has_default_at(i)))
        {
            return Ok(TrampEnter::Fallback((f, recv)));
        }
        if !st.exc_handlers.is_empty() {
            return Ok(TrampEnter::Fallback((f, recv)));
        }
        let Some(callee_code) = vm_precompiled_fn_code(&f) else {
            return Ok(TrampEnter::Fallback((f, recv)));
        };
        let next_slot = nfixed + usize::from(has_varargs) + usize::from(has_varkw);
        debug_assert!(matches!(f.kind, pyrust_core::UserFunctionKind::Regular));
        debug_assert_eq!(f.params.len(), next_slot);
        debug_assert!(!has_varargs || f.params[nfixed].is_args);
        debug_assert!(!has_varkw || f.params[nfixed + usize::from(has_varargs)].is_kwargs);
        debug_assert!(
            f.param_binds
                .iter()
                .enumerate()
                .all(|(i, b)| *b == pyrust_core::ParamBind::Reg(i as u32))
        );
        debug_assert!(next_slot <= callee_code.num_regs as usize);
        let num_regs = callee_code.num_regs as usize;
        let Some(base) = vm_tramp_arena_reserve(num_regs, &mut self.tramp_arena) else {
            return Ok(TrampEnter::Fallback((f, recv)));
        };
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
        // SAFETY: `st.call_depth_cell` was obtained from `call_depth_cell()` on
        // the current OS thread at `run_bytecode_inner_impl` entry.
        let Some(depth_guard) =
            (unsafe { CallDepthGuard::try_enter_with(st.call_depth_cell, max_call_depth(self)) })
        else {
            return Ok(TrampEnter::UnwindErr(self.recursion_limit_error()?));
        };
        debug_assert_eq!(self.tramp_arena.len(), base);
        let kwargs_dict = has_varkw.then(vm_tramp_empty_kwargs);
        if let Some(recv) = recv {
            if nfixed > 0 {
                let star_tuple = has_varargs.then(|| match (nfixed, argc) {
                    (1, 1) => {
                        Value::tuple_from_slice(std::slice::from_ref(&st.regs[arg0 as usize]))
                    }
                    (1, 2) => Value::tuple_pair(
                        st.regs[arg0 as usize].clone(),
                        st.regs[arg1 as usize].clone(),
                    ),
                    (2, 2) => {
                        Value::tuple_from_slice(std::slice::from_ref(&st.regs[arg1 as usize]))
                    }
                    _ => Value::tuple_from_slice(&[]),
                });
                // SAFETY: `base + num_regs <= capacity`, `next_slot <= num_regs`,
                // and `param_binds[0..next_slot] == Reg(0..next_slot)`.
                unsafe {
                    let dst_ptr = self.tramp_arena.as_mut_ptr().add(base);
                    dst_ptr.write(recv);
                    if nfixed >= 2 && argc >= 1 {
                        dst_ptr.add(1).write(st.regs[arg0 as usize].clone());
                        if nfixed >= 3 && argc >= 2 {
                            dst_ptr.add(2).write(st.regs[arg1 as usize].clone());
                        }
                    }
                    if nsupplied < nfixed {
                        vm_tramp_write_omitted_defaults_uninit(dst_ptr, &f, nsupplied, nfixed);
                    }
                    let mut tail = nfixed;
                    if let Some(star) = star_tuple {
                        dst_ptr.add(tail).write(star);
                        tail += 1;
                    }
                    if let Some(kw) = kwargs_dict {
                        dst_ptr.add(tail).write(kw);
                        tail += 1;
                    }
                    debug_assert_eq!(tail, next_slot);
                    for i in tail..num_regs {
                        dst_ptr.add(i).write(Value::unset());
                    }
                    self.tramp_arena.set_len(base + num_regs);
                }
            } else {
                // `recv.is_some()` and `nfixed == 0` implies `has_varargs`
                // because `!has_varargs && nsupplied > nfixed` returned above.
                debug_assert!(has_varargs);
                let star_tuple = match argc {
                    0 => Value::tuple_from_slice(std::slice::from_ref(&recv)),
                    1 => Value::tuple_pair(recv, st.regs[arg0 as usize].clone()),
                    _ => Value::tuple_triple(
                        recv,
                        st.regs[arg0 as usize].clone(),
                        st.regs[arg1 as usize].clone(),
                    ),
                };
                // SAFETY: `next_slot <= num_regs` and `param_binds[0..next_slot] == Reg(0..next_slot)`.
                unsafe {
                    let dst_ptr = self.tramp_arena.as_mut_ptr().add(base);
                    dst_ptr.write(star_tuple);
                    let mut tail = 1usize;
                    if let Some(kw) = kwargs_dict {
                        dst_ptr.add(tail).write(kw);
                        tail += 1;
                    }
                    debug_assert_eq!(tail, next_slot);
                    for i in tail..num_regs {
                        dst_ptr.add(i).write(Value::unset());
                    }
                    self.tramp_arena.set_len(base + num_regs);
                }
            }
        } else {
            let star_tuple = has_varargs.then(|| match (nfixed, argc) {
                (0, 1) => Value::tuple_from_slice(std::slice::from_ref(&st.regs[arg0 as usize])),
                (0, 2) => Value::tuple_pair(
                    st.regs[arg0 as usize].clone(),
                    st.regs[arg1 as usize].clone(),
                ),
                (1, 2) => Value::tuple_from_slice(std::slice::from_ref(&st.regs[arg1 as usize])),
                _ => Value::tuple_from_slice(&[]),
            });
            // SAFETY: `base + num_regs <= capacity`, `next_slot <= num_regs`,
            // and `param_binds[0..next_slot] == Reg(0..next_slot)`.
            unsafe {
                let dst_ptr = self.tramp_arena.as_mut_ptr().add(base);
                if nfixed >= 1 && argc >= 1 {
                    dst_ptr.write(st.regs[arg0 as usize].clone());
                    if nfixed >= 2 && argc >= 2 {
                        dst_ptr.add(1).write(st.regs[arg1 as usize].clone());
                    }
                }
                if nsupplied < nfixed {
                    vm_tramp_write_omitted_defaults_uninit(dst_ptr, &f, nsupplied, nfixed);
                }
                let mut tail = nfixed;
                if let Some(star) = star_tuple {
                    dst_ptr.add(tail).write(star);
                    tail += 1;
                }
                if let Some(kw) = kwargs_dict {
                    dst_ptr.add(tail).write(kw);
                    tail += 1;
                }
                debug_assert_eq!(tail, next_slot);
                for i in tail..num_regs {
                    dst_ptr.add(i).write(Value::unset());
                }
                self.tramp_arena.set_len(base + num_regs);
            }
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

    /// Plain-class construction trampoline entry (#3567): `Cls(*args)` on a
    /// call site whose current [`PlainClassPlan`] resolves `__init__` to an
    /// ordinary Python function runs that `__init__` as a trampolined frame
    /// instead of a nested native VM entry.
    ///
    /// Allocates the instance exactly as `construct_plain_class` does
    /// (including the #3341 finalizer accounting), then binds it to `self` and
    /// the call's arguments to the remaining parameters like a bound-method
    /// call. A second reference to the instance waits in one hidden arena slot
    /// just above the callee's registers, out of the frame's reach: `__init__`
    /// may rebind its local `self`, yet the call still produces the allocated
    /// object. The frame's `dst` carries [`TRAMP_DST_CONSTRUCTOR`], so its
    /// return goes through [`Self::vm_tramp_constructor_return`]; an unwind
    /// truncates the slot with the frame, dropping the half-built instance.
    ///
    /// Out of line, unlike the other entries: only constructions reach it
    /// (allocation-only plans are filtered inline by the caller), so its body
    /// stays out of the hot `Insn::Call` arm for a call's few ns.
    #[inline(never)]
    fn vm_tramp_try_plain_class_init(
        &mut self,
        func_reg: u32,
        argc: u8,
        class: &Rc<RefCell<PyClass>>,
        plan: &super::calls::PlainClassPlan,
        st: &mut UnwindState,
    ) -> Result<TrampEnter<()>> {
        if self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS != 0 {
            return Ok(TrampEnter::Fallback(()));
        }
        // An allocation-only plan declines on its first test. A stale plan is
        // refreshed (or the site demoted) by the native construction path.
        let Some(f) = plan.trampoline_init() else {
            return Ok(TrampEnter::Fallback(()));
        };
        if !plan.is_current(class) {
            return Ok(TrampEnter::Fallback(()));
        }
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
        // SAFETY: `st.call_depth_cell` was obtained from `call_depth_cell()` on
        // the current OS thread at `run_bytecode_inner_impl` entry.
        let Some(depth_guard) =
            (unsafe { CallDepthGuard::try_enter_with(st.call_depth_cell, max_call_depth(self)) })
        else {
            return Ok(TrampEnter::UnwindErr(self.recursion_limit_error()?));
        };
        if argc != 0 {
            let start = func_reg as usize + 1;
            let args_slice = &(**st.regs)[start..start + argc as usize];
            if args_slice.iter().any(Value::is_unset) {
                return Ok(TrampEnter::VmErr(vm_tramp_unset_arg_err(
                    st.regs,
                    func_reg + 1,
                    argc as usize,
                    *st.num_locals,
                )));
            }
        }
        let instance = self.allocate_plain_instance(class, plan);
        let arity = f.trampoline_arity.get() as usize;
        debug_assert_eq!(self.tramp_arena.len(), base);
        // SAFETY: `vm_tramp_check_gate` verified `base + num_regs + 1 <= capacity`,
        // `arity <= num_regs`, and `param_binds[0..arity] == Reg(0..arity)`.
        // Every positional argument in `args_slice` was validated non-unset above.
        unsafe {
            let dst_ptr = self.tramp_arena.as_mut_ptr().add(base);
            dst_ptr.write(instance.clone());
            if argc != 0 {
                let start = func_reg as usize + 1;
                let args_slice = &(**st.regs)[start..start + argc as usize];
                for (i, arg) in args_slice.iter().enumerate() {
                    dst_ptr.add(1 + i).write(arg.clone());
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
        debug_assert_eq!(func_reg & TRAMP_DST_CONSTRUCTOR, 0);
        self.vm_tramp_commit_frame(
            func_reg | TRAMP_DST_CONSTRUCTOR,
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
        // A loop-bearing `__init__` already holds a real handle; mark a
        // loop-free one so its return still leaves the plain path.
        if let Some(frame) = self.tramp_stack.last_mut()
            && frame.parked_iter_slots == NO_PARKED_ITER_SLOTS
        {
            frame.parked_iter_slots = SPECIAL_RETURN_NO_PARKED_ITER_SLOTS;
        }
        Ok(TrampEnter::Entered)
    }

    /// User-class operator dunder trampoline entry (#3572): runs the forward
    /// dunder a `BinOp` / `GetItem` site's user-dunder cache resolved as
    /// `function(regs[lhs], regs[rhs])`, binding like a bound-method call.
    ///
    /// With `binary`, the frame carries [`TRAMP_DST_BINARY_DUNDER`] so its
    /// return goes through [`Self::vm_tramp_dunder_return`], which
    /// hands a `NotImplemented` result back to the generic dispatch chain.
    /// A subscript frame is an ordinary frame: `__getitem__`'s result is the
    /// subscript's value whatever it is.
    ///
    /// Inlined into the two out-of-line site handlers below, so the `BinOp` /
    /// `GetItem` arms keep their size on the primitive paths.
    #[inline(always)]
    fn vm_tramp_try_user_dunder(
        &mut self,
        dst: u32,
        binary: bool,
        function: &Rc<pyrust_core::UserFunction>,
        lhs: u32,
        rhs: u32,
        st: &mut UnwindState,
    ) -> Result<TrampEnter<()>> {
        debug_assert_eq!(dst & TRAMP_DST_SPECIAL_RETURN, 0);
        let recv = match vm_read(st.regs, lhs, *st.num_locals) {
            Ok(v) => v,
            Err(e) => return Ok(TrampEnter::VmErr(e)),
        };
        let flagged_dst = if binary {
            dst | TRAMP_DST_BINARY_DUNDER
        } else {
            dst
        };
        let entered = self.vm_tramp_try_method(flagged_dst, function, recv, rhs, 1, st)?;
        if binary
            && matches!(entered, TrampEnter::Entered)
            && let Some(frame) = self.tramp_stack.last_mut()
            && frame.parked_iter_slots == NO_PARKED_ITER_SLOTS
        {
            // Route a loop-free dunder's return off the plain path too.
            frame.parked_iter_slots = SPECIAL_RETURN_NO_PARKED_ITER_SLOTS;
        }
        Ok(entered)
    }

    /// `Insn::BinOp` whose user-dunder cache hit (#3572): run `function` on
    /// the trampoline, or — when the trampoline declines — evaluate the
    /// operator through the generic dispatch (which resolves and calls the
    /// same dunder natively) and report `Fallback`.
    #[inline(never)]
    fn vm_binop_user_dunder(
        &mut self,
        function: &Rc<pyrust_core::UserFunction>,
        dst: u32,
        lhs: u32,
        op: crate::ast::BinaryOp,
        rhs: u32,
        st: &mut UnwindState,
    ) -> Result<TrampEnter<()>> {
        match self.vm_tramp_try_user_dunder(dst, true, function, lhs, rhs, st)? {
            TrampEnter::Fallback(()) => {}
            other => return Ok(other),
        }
        // SAFETY: `*st.code_ptr` borrows the active caller frame's live `FnCode`.
        let code = unsafe { &**st.code_ptr };
        let cache_slot = (*st.pc).wrapping_sub(1);
        match self.exec_binop_eval_slow(
            st.regs,
            code,
            cache_slot,
            dst,
            lhs,
            op,
            rhs,
            *st.num_locals,
        ) {
            Ok(()) => Ok(TrampEnter::Fallback(())),
            Err(e) => Ok(TrampEnter::VmErr(e)),
        }
    }

    /// `Insn::GetItem` on a Python-class instance (#3572, #3633): on a
    /// canonical `collections.defaultdict` cache hit, evaluate the subscript
    /// directly on its dict backing; on a user-dunder cache hit, run the cached
    /// `__getitem__` on the trampoline; otherwise fill the site's cache and
    /// report `Fallback(None)`, after which the arm evaluates the subscript
    /// generically.
    #[inline(never)]
    fn vm_get_item_user_dunder(
        &mut self,
        code: &crate::bytecode::FnCode,
        dst: u32,
        obj: u32,
        idx: u32,
        st: &mut UnwindState,
    ) -> Result<TrampEnter<Option<Value>>> {
        let site_pc = *st.pc - 1;
        match probe_subscript_instance_cache(
            code,
            site_pc,
            &st.regs[obj as usize],
            &st.regs[idx as usize],
        ) {
            SubscriptInstanceCacheProbe::DefaultDict => {
                match self.exec_defaultdict_getitem(&st.regs[obj as usize], &st.regs[idx as usize])
                {
                    Ok(val) => Ok(TrampEnter::Fallback(Some(val))),
                    Err(e) => Ok(TrampEnter::VmErr(e)),
                }
            }
            SubscriptInstanceCacheProbe::UserDunder(function) => {
                match self.vm_tramp_try_user_dunder(dst, false, &function, obj, idx, st)? {
                    TrampEnter::Entered => Ok(TrampEnter::Entered),
                    TrampEnter::Fallback(()) => Ok(TrampEnter::Fallback(None)),
                    TrampEnter::UnwindErr(e) => Ok(TrampEnter::UnwindErr(e)),
                    TrampEnter::VmErr(e) => Ok(TrampEnter::VmErr(e)),
                }
            }
            SubscriptInstanceCacheProbe::Miss => {
                fill_user_dunder_cache(
                    code,
                    site_pc,
                    &st.regs[obj as usize],
                    &st.regs[idx as usize],
                    UserDunderSite::Subscript,
                );
                Ok(TrampEnter::Fallback(None))
            }
        }
    }

    /// Keyword-plan trampoline entry (#3591), shared by `Insn::CallKw` and
    /// `Insn::CallMethodKw`: runs `f` as a trampolined frame when the call
    /// site's keyword plan ([`crate::bytecode::KwCallSimpleCache`]) matches
    /// `f`'s prototype and this call's shape.
    ///
    /// Binds `recv` (a bound method's receiver) to param 0, the `npos_args`
    /// positionals in `regs[args_base..]` to the following params, each keyword
    /// value (the registers right after them) to its plan slot, and each
    /// omitted param from its default, straight into the arena window. The plan
    /// is read in place under the cache's short borrow, so a hit clones
    /// nothing. A missing or non-matching plan, a callee the plan marks
    /// ineligible, an overridden `__defaults__` / `__kwdefaults__`, or a
    /// failing gate declines; the native keyword path then fills the plan or
    /// raises the CPython diagnostic.
    #[allow(clippy::too_many_arguments)]
    #[inline(always)]
    fn vm_tramp_try_kw_plan(
        &mut self,
        code: &crate::bytecode::FnCode,
        site_pc: usize,
        dst: u32,
        f: &Rc<pyrust_core::UserFunction>,
        recv: Option<&Rc<RefCell<pyrust_core::PyInstance>>>,
        args_base: u32,
        npos_args: usize,
        st: &mut UnwindState,
    ) -> Result<TrampEnter<()>> {
        if f.defaults_override.borrow().is_some() {
            return Ok(TrampEnter::Fallback(()));
        }
        let eff_npos = npos_args + usize::from(recv.is_some());
        let cache = code.kwcall_cache.borrow();
        let plan = match cache.get(site_pc) {
            Some(crate::bytecode::KwCallCacheEntry::Simple(plan)) => plan,
            Some(crate::bytecode::KwCallCacheEntry::Variadic(_)) => {
                drop(cache);
                return self.vm_tramp_try_kw_variadic(
                    code, site_pc, dst, f, recv, args_base, npos_args, st,
                );
            }
            _ => return Ok(TrampEnter::Fallback(())),
        };
        if !plan.trampoline
            || plan.npos as usize != eff_npos
            || plan.param_binds_ptr.as_ptr() != Rc::as_ptr(&f.param_binds)
        {
            return Ok(TrampEnter::Fallback(()));
        }
        let Some((callee_code, base)) =
            vm_tramp_kw_gate(f, st.exc_handlers, 0, &mut self.tramp_arena)
        else {
            return Ok(TrampEnter::Fallback(()));
        };
        let num_regs = callee_code.num_regs as usize;
        let callee_num_locals = callee_code.num_locals;
        let callee_num_iters = callee_code.num_iters;
        let callee_is_class_method = callee_code.is_class_method;
        let callee_code_ptr: *const crate::bytecode::FnCode = callee_code;
        // SAFETY: `st.call_depth_cell` was obtained from `call_depth_cell()` on
        // the current OS thread at `run_bytecode_inner_impl` entry.
        let Some(depth_guard) =
            (unsafe { CallDepthGuard::try_enter_with(st.call_depth_cell, max_call_depth(self)) })
        else {
            return Ok(TrampEnter::UnwindErr(self.recursion_limit_error()?));
        };
        debug_assert_eq!(self.tramp_arena.len(), base);
        Value::extend_unset(&mut self.tramp_arena, num_regs);
        let first_arg = usize::from(recv.is_some());
        if let Some(recv) = recv
            && let pyrust_core::ParamBind::Reg(r) = f.param_binds[0]
        {
            self.tramp_arena[base + r as usize] = Value::py_instance(Rc::clone(recv));
        }
        for i in 0..npos_args {
            let v = match vm_read(st.regs, args_base + i as u32, *st.num_locals) {
                Ok(v) => v,
                Err(e) => {
                    Value::truncate_values(&mut self.tramp_arena, base);
                    return Ok(TrampEnter::VmErr(e));
                }
            };
            if let pyrust_core::ParamBind::Reg(r) = f.param_binds[first_arg + i] {
                self.tramp_arena[base + r as usize] = v;
            }
        }
        let kw_base = args_base + npos_args as u32;
        for (i, &pi) in plan.slots.iter().enumerate() {
            let v = match vm_read(st.regs, kw_base + i as u32, *st.num_locals) {
                Ok(v) => v,
                Err(e) => {
                    Value::truncate_values(&mut self.tramp_arena, base);
                    return Ok(TrampEnter::VmErr(e));
                }
            };
            if let pyrust_core::ParamBind::Reg(r) = f.param_binds[pi as usize] {
                self.tramp_arena[base + r as usize] = v;
            }
        }
        for &pi in &plan.omitted {
            // Present for every closure of the prototype the plan was built
            // for, since no `__defaults__` override is installed; decline
            // defensively rather than leave the parameter unbound.
            let Some(default) = f.params.default_at(pi as usize) else {
                Value::truncate_values(&mut self.tramp_arena, base);
                return Ok(TrampEnter::Fallback(()));
            };
            if let pyrust_core::ParamBind::Reg(r) = f.param_binds[pi as usize] {
                self.tramp_arena[base + r as usize] = default.clone();
            }
        }
        drop(cache);
        if let Some(slot) = f.self_bind {
            self.tramp_arena[base + slot as usize] = Value::user_function(Rc::clone(f));
        }
        self.vm_tramp_commit_frame(
            dst,
            base,
            num_regs,
            callee_code_ptr,
            callee_num_locals,
            callee_num_iters,
            callee_is_class_method,
            Rc::clone(f),
            depth_guard,
            None,
            st,
        );
        Ok(TrampEnter::Entered)
    }

    /// Positional trampoline entry for a callee with `*args` and/or
    /// `**kwargs` (#3637): `f(a, b)` on `def f(*a, **k)`, `def f(x, *a)`,
    /// `def f(x, **k)`, ..., or a bound method of one (`recv` binds first).
    ///
    /// The fixed parameters take the leading positionals, missing trailing
    /// ones and every keyword-only parameter take their defaults, the surplus
    /// positionals pack into the `*args` tuple, and `**kwargs` gets a fresh
    /// empty dict. Declines (leaving the native binder to run the call or
    /// raise CPython's `TypeError`) when the callee is not trampoline-eligible,
    /// `__defaults__` / `__kwdefaults__` was reassigned, too many positionals
    /// meet no `*args`, or a parameter would stay unbound.
    ///
    /// Out of line: only variadic callees, which never pass the positional
    /// trampoline's arity gate, reach it.
    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    fn vm_tramp_try_variadic(
        &mut self,
        dst: u32,
        f: &Rc<pyrust_core::UserFunction>,
        recv: Option<Value>,
        args_base: u32,
        argc: u8,
        st: &mut UnwindState,
    ) -> Result<TrampEnter<()>> {
        if self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS != 0 {
            return Ok(TrampEnter::Fallback(()));
        }
        let raw_arity = f.trampoline_arity.get();
        if raw_arity != pyrust_core::UserFunction::TRAMPOLINE_INELIGIBLE
            && raw_arity
                & (pyrust_core::UserFunction::TRAMPOLINE_VARARGS_FLAG
                    | pyrust_core::UserFunction::TRAMPOLINE_VARKW_FLAG)
                != 0
        {
            return self.vm_tramp_enter_varargs_fast(dst, f, recv, args_base, argc, raw_arity, st);
        }
        if f.defaults_override.borrow().is_some() {
            return Ok(TrampEnter::Fallback(()));
        }
        let Some(shape) = Self::variadic_trampoline_shape(f) else {
            return Ok(TrampEnter::Fallback(()));
        };
        let params = &f.params;
        let nsupplied = argc as usize + usize::from(recv.is_some());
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
            vm_tramp_kw_gate(f, st.exc_handlers, 0, &mut self.tramp_arena)
        else {
            return Ok(TrampEnter::Fallback(()));
        };
        let num_regs = callee_code.num_regs as usize;
        let callee_num_locals = callee_code.num_locals;
        let callee_num_iters = callee_code.num_iters;
        let callee_is_class_method = callee_code.is_class_method;
        let callee_code_ptr: *const crate::bytecode::FnCode = callee_code;
        // SAFETY: `st.call_depth_cell` was obtained from `call_depth_cell()` on
        // the current OS thread at `run_bytecode_inner_impl` entry.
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
                vm_tramp_bind_param(&mut self.tramp_arena, base, f, 0, recv);
            } else {
                star_items.push(recv);
            }
            pi = 1;
        }
        for i in 0..u32::from(argc) {
            let v = match vm_read(st.regs, args_base + i, *st.num_locals) {
                Ok(v) => v,
                Err(e) => {
                    Value::truncate_values(&mut self.tramp_arena, base);
                    return Ok(TrampEnter::VmErr(e));
                }
            };
            if pi < shape.nfixed {
                vm_tramp_bind_param(&mut self.tramp_arena, base, f, pi, v);
            } else {
                star_items.push(v);
            }
            pi += 1;
        }
        for omitted in (nbound..shape.nfixed).chain(kwonly) {
            if let Some(default) = params.default_at(omitted) {
                vm_tramp_bind_param(&mut self.tramp_arena, base, f, omitted, default.clone());
            }
        }
        if let Some(star) = shape.star {
            let tuple = vm_tramp_star_tuple(star_items);
            vm_tramp_bind_param(&mut self.tramp_arena, base, f, star, tuple);
        }
        if let Some(varkw) = shape.varkw {
            vm_tramp_bind_param(
                &mut self.tramp_arena,
                base,
                f,
                varkw,
                vm_tramp_empty_kwargs(),
            );
        }
        if let Some(slot) = f.self_bind {
            self.tramp_arena[base + slot as usize] = Value::user_function(Rc::clone(f));
        }
        self.vm_tramp_commit_frame(
            dst,
            base,
            num_regs,
            callee_code_ptr,
            callee_num_locals,
            callee_num_iters,
            callee_is_class_method,
            Rc::clone(f),
            depth_guard,
            None,
            st,
        );
        Ok(TrampEnter::Entered)
    }

    /// Keyword trampoline entry for a callee with `*args` and/or `**kwargs`
    /// (#3637), through the site's [`crate::bytecode::KwCallVariadicCache`]
    /// plan: `f(1, x=2)` on `def f(*a, **k)`, `o.m(x=1)` on
    /// `def m(self, **k)`, ...
    ///
    /// Positionals (a bound method's `recv` first) fill the fixed parameters
    /// and pack the surplus into `*args`; each keyword binds its planned
    /// parameter or collects, in call order, into a fresh presized `**kwargs`
    /// dict; omitted parameters take their defaults. A plan for another
    /// prototype or positional count, or a failing gate, declines.
    /// `vm_tramp_try_kw_plan` already declined a `__defaults__` override.
    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    fn vm_tramp_try_kw_variadic(
        &mut self,
        code: &crate::bytecode::FnCode,
        site_pc: usize,
        dst: u32,
        f: &Rc<pyrust_core::UserFunction>,
        recv: Option<&Rc<RefCell<pyrust_core::PyInstance>>>,
        args_base: u32,
        npos_args: usize,
        st: &mut UnwindState,
    ) -> Result<TrampEnter<()>> {
        let eff_npos = npos_args + usize::from(recv.is_some());
        let cache = code.kwcall_cache.borrow();
        let Some(crate::bytecode::KwCallCacheEntry::Variadic(plan)) = cache.get(site_pc) else {
            return Ok(TrampEnter::Fallback(()));
        };
        if plan.npos as usize != eff_npos
            || plan.param_binds_ptr.as_ptr() != Rc::as_ptr(&f.param_binds)
        {
            return Ok(TrampEnter::Fallback(()));
        }
        let Some((callee_code, base)) =
            vm_tramp_kw_gate(f, st.exc_handlers, 0, &mut self.tramp_arena)
        else {
            return Ok(TrampEnter::Fallback(()));
        };
        let num_regs = callee_code.num_regs as usize;
        let callee_num_locals = callee_code.num_locals;
        let callee_num_iters = callee_code.num_iters;
        let callee_is_class_method = callee_code.is_class_method;
        let callee_code_ptr: *const crate::bytecode::FnCode = callee_code;
        // SAFETY: `st.call_depth_cell` was obtained from `call_depth_cell()` on
        // the current OS thread at `run_bytecode_inner_impl` entry.
        let Some(depth_guard) =
            (unsafe { CallDepthGuard::try_enter_with(st.call_depth_cell, max_call_depth(self)) })
        else {
            return Ok(TrampEnter::UnwindErr(self.recursion_limit_error()?));
        };
        debug_assert_eq!(self.tramp_arena.len(), base);
        Value::extend_unset(&mut self.tramp_arena, num_regs);
        let nfixed = plan.nfixed as usize;
        let mut star_items: smallvec::SmallVec<[Value; 4]> = smallvec::SmallVec::new();
        let mut pi = 0usize;
        if let Some(recv) = recv {
            let recv = Value::py_instance(Rc::clone(recv));
            if nfixed > 0 {
                vm_tramp_bind_param(&mut self.tramp_arena, base, f, 0, recv);
            } else {
                star_items.push(recv);
            }
            pi = 1;
        }
        for i in 0..npos_args as u32 {
            let v = match vm_read(st.regs, args_base + i, *st.num_locals) {
                Ok(v) => v,
                Err(e) => {
                    Value::truncate_values(&mut self.tramp_arena, base);
                    return Ok(TrampEnter::VmErr(e));
                }
            };
            if pi < nfixed {
                vm_tramp_bind_param(&mut self.tramp_arena, base, f, pi, v);
            } else {
                star_items.push(v);
            }
            pi += 1;
        }
        let kw_base = args_base + npos_args as u32;
        for (i, &slot) in plan.slots.iter().enumerate() {
            if slot == crate::bytecode::KW_SLOT_VARKW {
                continue;
            }
            let v = match vm_read(st.regs, kw_base + i as u32, *st.num_locals) {
                Ok(v) => v,
                Err(e) => {
                    Value::truncate_values(&mut self.tramp_arena, base);
                    return Ok(TrampEnter::VmErr(e));
                }
            };
            vm_tramp_bind_param(&mut self.tramp_arena, base, f, slot as usize, v);
        }
        if let Some(varkw) = plan.varkw {
            let regs = &*st.regs;
            let num_locals = *st.num_locals;
            let dict = Value::dict_presized_with(plan.varkw_names.len(), true, |dict| {
                let mut names = plan.varkw_names.iter();
                for (i, &slot) in plan.slots.iter().enumerate() {
                    if slot == crate::bytecode::KW_SLOT_VARKW
                        && let Some(name) = names.next()
                    {
                        let v = vm_read(regs, kw_base + i as u32, num_locals)?;
                        dict.insert(pyrust_core::PyKey::Str(name.clone()), v);
                    }
                }
                Ok(())
            });
            match dict {
                Ok(dict) => {
                    vm_tramp_bind_param(&mut self.tramp_arena, base, f, varkw as usize, dict);
                }
                Err(e) => {
                    Value::truncate_values(&mut self.tramp_arena, base);
                    return Ok(TrampEnter::VmErr(e));
                }
            }
        }
        for &omitted in &plan.omitted {
            // Present while no `__defaults__` override is installed (see
            // `vm_tramp_try_kw_plan`); decline rather than leave it unbound.
            let Some(default) = f.params.default_at(omitted as usize) else {
                Value::truncate_values(&mut self.tramp_arena, base);
                return Ok(TrampEnter::Fallback(()));
            };
            vm_tramp_bind_param(
                &mut self.tramp_arena,
                base,
                f,
                omitted as usize,
                default.clone(),
            );
        }
        if let Some(star) = plan.star {
            let tuple = vm_tramp_star_tuple(star_items);
            vm_tramp_bind_param(&mut self.tramp_arena, base, f, star as usize, tuple);
        }
        drop(cache);
        if let Some(slot) = f.self_bind {
            self.tramp_arena[base + slot as usize] = Value::user_function(Rc::clone(f));
        }
        self.vm_tramp_commit_frame(
            dst,
            base,
            num_regs,
            callee_code_ptr,
            callee_num_locals,
            callee_num_iters,
            callee_is_class_method,
            Rc::clone(f),
            depth_guard,
            None,
            st,
        );
        Ok(TrampEnter::Entered)
    }

    /// Keyword plain-class construction trampoline entry (#3592):
    /// `Cls(*pos, **kw)` on an `Insn::CallKw` site whose current
    /// [`PlainClassPlan`] resolves `__init__` to an ordinary Python function,
    /// and whose keyword plan ([`crate::bytecode::KwCallSimpleCache`], built
    /// for that `__init__` with the instance as its first positional) matches,
    /// runs `__init__` as a trampolined constructor frame.
    ///
    /// The keyword counterpart of [`Self::vm_tramp_try_plain_class_init`]: the
    /// arguments bind as [`Self::vm_tramp_try_kw_plan`] binds them, then the
    /// instance is allocated (with the #3341 finalizer accounting), bound to
    /// `self` and parked in the hidden slot above the callee's registers, and
    /// the frame returns through [`Self::vm_tramp_constructor_return`].  Any
    /// missing, stale or non-matching plan declines; the native keyword
    /// construction then refreshes the plans or raises the diagnostic.
    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    fn vm_tramp_try_plain_class_init_kw(
        &mut self,
        code: &crate::bytecode::FnCode,
        site_pc: usize,
        func_reg: u32,
        callee: &Value,
        class: &Rc<RefCell<PyClass>>,
        npos_args: usize,
        st: &mut UnwindState,
    ) -> Result<TrampEnter<()>> {
        let Some(plan) = Self::probe_keyword_class_plan(code, site_pc, callee) else {
            return Ok(TrampEnter::Fallback(()));
        };
        let Some(f) = plan.python_init() else {
            return Ok(TrampEnter::Fallback(()));
        };
        if !plan.is_current(class) || f.defaults_override.borrow().is_some() {
            return Ok(TrampEnter::Fallback(()));
        }
        let eff_npos = npos_args + 1;
        let cache = code.kwcall_cache.borrow();
        let Some(crate::bytecode::KwCallCacheEntry::Simple(kw_plan)) = cache.get(site_pc) else {
            return Ok(TrampEnter::Fallback(()));
        };
        if !kw_plan.trampoline
            || kw_plan.npos as usize != eff_npos
            || kw_plan.param_binds_ptr.as_ptr() != Rc::as_ptr(&f.param_binds)
        {
            return Ok(TrampEnter::Fallback(()));
        }
        let Some((callee_code, base)) =
            vm_tramp_kw_gate(&f, st.exc_handlers, 1, &mut self.tramp_arena)
        else {
            return Ok(TrampEnter::Fallback(()));
        };
        let num_regs = callee_code.num_regs as usize;
        let callee_num_locals = callee_code.num_locals;
        let callee_num_iters = callee_code.num_iters;
        let callee_is_class_method = callee_code.is_class_method;
        let callee_code_ptr: *const crate::bytecode::FnCode = callee_code;
        // SAFETY: `st.call_depth_cell` was obtained from `call_depth_cell()` on
        // the current OS thread at `run_bytecode_inner_impl` entry.
        let Some(depth_guard) =
            (unsafe { CallDepthGuard::try_enter_with(st.call_depth_cell, max_call_depth(self)) })
        else {
            return Ok(TrampEnter::UnwindErr(self.recursion_limit_error()?));
        };
        let instance_slot = base + num_regs;
        debug_assert_eq!(self.tramp_arena.len(), base);
        Value::extend_unset(&mut self.tramp_arena, num_regs + 1);
        for i in 0..npos_args {
            let v = match vm_read(st.regs, func_reg + 1 + i as u32, *st.num_locals) {
                Ok(v) => v,
                Err(e) => {
                    Value::truncate_values(&mut self.tramp_arena, base);
                    return Ok(TrampEnter::VmErr(e));
                }
            };
            if let pyrust_core::ParamBind::Reg(r) = f.param_binds[1 + i] {
                self.tramp_arena[base + r as usize] = v;
            }
        }
        let kw_base = func_reg + 1 + npos_args as u32;
        for (i, &pi) in kw_plan.slots.iter().enumerate() {
            let v = match vm_read(st.regs, kw_base + i as u32, *st.num_locals) {
                Ok(v) => v,
                Err(e) => {
                    Value::truncate_values(&mut self.tramp_arena, base);
                    return Ok(TrampEnter::VmErr(e));
                }
            };
            if let pyrust_core::ParamBind::Reg(r) = f.param_binds[pi as usize] {
                self.tramp_arena[base + r as usize] = v;
            }
        }
        for &pi in &kw_plan.omitted {
            // Present while no `__defaults__` override is installed (see
            // `vm_tramp_try_kw_plan`); decline rather than leave it unbound.
            let Some(default) = f.params.default_at(pi as usize) else {
                Value::truncate_values(&mut self.tramp_arena, base);
                return Ok(TrampEnter::Fallback(()));
            };
            if let pyrust_core::ParamBind::Reg(r) = f.param_binds[pi as usize] {
                self.tramp_arena[base + r as usize] = default.clone();
            }
        }
        drop(cache);
        let instance = self.allocate_plain_instance(class, &plan);
        if let pyrust_core::ParamBind::Reg(r) = f.param_binds[0] {
            self.tramp_arena[base + r as usize] = instance.clone();
        }
        self.tramp_arena[instance_slot] = instance;
        if let Some(slot) = f.self_bind {
            self.tramp_arena[base + slot as usize] = Value::user_function(Rc::clone(&f));
        }
        debug_assert_eq!(func_reg & TRAMP_DST_CONSTRUCTOR, 0);
        self.vm_tramp_commit_frame(
            func_reg | TRAMP_DST_CONSTRUCTOR,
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
        // As in the positional entry: a loop-free `__init__` still leaves the
        // plain return path.
        if let Some(frame) = self.tramp_stack.last_mut()
            && frame.parked_iter_slots == NO_PARKED_ITER_SLOTS
        {
            frame.parked_iter_slots = SPECIAL_RETURN_NO_PARKED_ITER_SLOTS;
        }
        Ok(TrampEnter::Entered)
    }

    /// Execute an `Insn::CallKw` or `Insn::CallMethodKw` (#3591).
    ///
    /// Out of line, behind a single dispatch arm, so the hot loop grows by
    /// just one call: positional `Insn::Call` / `Insn::CallMethod` measurably
    /// react to the loop's size.
    #[inline(never)]
    fn vm_exec_keyword_call(
        &mut self,
        code: &crate::bytecode::FnCode,
        insn: &crate::bytecode::Insn,
        st: &mut UnwindState,
    ) -> Result<TrampEnter<()>> {
        match *insn {
            crate::bytecode::Insn::CallKw {
                func,
                total,
                nkw,
                kwnames_idx,
            } => self.vm_exec_call_kw(code, func, total, nkw, kwnames_idx, st),
            crate::bytecode::Insn::CallMethodKw(desc_idx) => {
                self.vm_exec_call_method_kw(code, desc_idx, st)
            }
            _ => unreachable!("vm_exec_keyword_call on a non-keyword call"),
        }
    }

    /// Execute a registered `NativeNewKwFastFn` directly on the caller's
    /// register window + constant `kwnames` tuple slice (#4167), with zero
    /// `ExpandedCallArg`, zero `String` clones, and zero `PyDict` allocation.
    #[allow(clippy::too_many_arguments)]
    #[inline(always)]
    fn vm_try_native_new_kw_fast(
        &mut self,
        class: &Rc<RefCell<PyClass>>,
        plan: &super::calls::PlainClassPlan,
        code: &crate::bytecode::FnCode,
        args_base: u32,
        total: u8,
        kwnames_idx: u16,
        st: &mut UnwindState,
    ) -> Result<Option<Value>> {
        let Some(kw_fast) = plan.native_new_kw_fast() else {
            return Ok(None);
        };
        if !plan.is_current(class) {
            return Ok(None);
        }
        let Some(kwnames) = code
            .consts
            .get(kwnames_idx as usize)
            .and_then(Value::as_tuple)
        else {
            return Ok(None);
        };
        let start = args_base as usize;
        let end = start + usize::from(total);
        let args = &(**st.regs)[start..end];
        if args.iter().any(Value::is_unset) {
            for offset in 0..u32::from(total) {
                let reg = args_base + offset;
                if st.regs[reg as usize].is_unset() {
                    vm_read(st.regs, reg, *st.num_locals)?;
                }
            }
        }
        kw_fast(self, class, args, kwnames)
    }

    /// Execute `Insn::CallKw` (#2382 / #3591 / #4167): enter a plain Python
    /// function (or bound method) on the trampoline through the site's keyword
    /// plan, or invoke a planned `NativeNewKwFastFn` (`timedelta(days=...)`)
    /// directly on the register window, else run natively through `exec_call_kw`.
    #[inline(always)]
    fn vm_exec_call_kw(
        &mut self,
        code: &crate::bytecode::FnCode,
        func: u32,
        total: u8,
        nkw: u8,
        kwnames_idx: u16,
        st: &mut UnwindState,
    ) -> Result<TrampEnter<()>> {
        let pc = *st.pc;
        if self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS == 0 && !st.regs[func as usize].is_unset() {
            // Own the callee: entering the frame swaps out the caller's registers.
            let callee = st.regs[func as usize].clone();
            let npos_args = usize::from(total - nkw);
            if let Some((f, recv)) = kw_call_user_target(&callee) {
                match self.vm_tramp_try_kw_plan(
                    code,
                    pc - 1,
                    func,
                    f,
                    recv,
                    func + 1,
                    npos_args,
                    st,
                )? {
                    TrampEnter::Fallback(()) => {}
                    other => return Ok(other),
                }
            } else if let ValueKind::PyClass(class) = callee.kind()
                && let Some(plan) = Self::probe_keyword_class_plan(code, pc - 1, &callee)
            {
                if plan.native_new_kw_fast().is_some() {
                    match self.vm_try_native_new_kw_fast(
                        class,
                        &plan,
                        code,
                        func + 1,
                        total,
                        kwnames_idx,
                        st,
                    ) {
                        Ok(Some(v)) => {
                            st.regs[func as usize] = v;
                            return Ok(TrampEnter::Fallback(()));
                        }
                        Ok(None) => {}
                        Err(e) => return Ok(TrampEnter::VmErr(e)),
                    }
                } else {
                    match self.vm_tramp_try_plain_class_init_kw(
                        code,
                        pc - 1,
                        func,
                        &callee,
                        class,
                        npos_args,
                        st,
                    )? {
                        TrampEnter::Fallback(()) => {}
                        other => return Ok(other),
                    }
                }
            }
        }
        match self.exec_call_kw(
            st.regs,
            code,
            pc,
            func,
            total,
            nkw,
            kwnames_idx,
            *st.num_locals,
        ) {
            Ok(v) => {
                st.regs[func as usize] = v;
                Ok(TrampEnter::Fallback(()))
            }
            Err(e) => Ok(TrampEnter::VmErr(e)),
        }
    }

    /// Execute `Insn::CallMethodKw` (#2392 / #3591 / #4167): resolve the method
    /// through the site's inline method cache once, enter it on the trampoline
    /// through the site's keyword plan (or invoke a module-cached
    /// `NativeNewKwFastFn` such as `datetime.timedelta(days=...)` directly on
    /// the register window), else run natively through `exec_call_method_kw`.
    #[inline(always)]
    fn vm_exec_call_method_kw(
        &mut self,
        code: &crate::bytecode::FnCode,
        desc_idx: crate::bytecode::DescIdx,
        st: &mut UnwindState,
    ) -> Result<TrampEnter<()>> {
        let desc = *code.descs[desc_idx as usize].as_call_method_kw();
        let site_pc = *st.pc - 1;
        let resolved = code.names.get(desc.name_idx as usize).and_then(|method| {
            self.resolve_method_cached(st.regs, desc.obj, method, code, site_pc)
        });
        if let Some((f, recv)) = &resolved
            && self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS == 0
        {
            let npos_args = usize::from(desc.total - desc.nkw);
            match self.vm_tramp_try_kw_plan(
                code,
                site_pc,
                desc.dst,
                f,
                Some(recv),
                desc.args_base,
                npos_args,
                st,
            )? {
                TrampEnter::Fallback(()) => {}
                other => return Ok(other),
            }
        } else if resolved.is_none()
            && self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS == 0
            && let Some((class, plan)) = self.probe_module_native_new_kw_plan(
                code,
                site_pc,
                desc.name_idx,
                &st.regs[desc.obj as usize],
            )
        {
            match self.vm_try_native_new_kw_fast(
                &class,
                &plan,
                code,
                desc.args_base,
                desc.total,
                desc.kwnames_idx,
                st,
            ) {
                Ok(Some(v)) => {
                    st.regs[desc.dst as usize] = v;
                    return Ok(TrampEnter::Fallback(()));
                }
                Ok(None) => {}
                Err(e) => return Ok(TrampEnter::VmErr(e)),
            }
        }
        match self.exec_call_method_kw(
            st.regs,
            *st.num_locals,
            desc.obj,
            desc.name_idx,
            desc.args_base,
            desc.total,
            desc.nkw,
            desc.kwnames_idx,
            resolved,
            code,
            site_pc,
        ) {
            Ok(v) => {
                st.regs[desc.dst as usize] = v;
                Ok(TrampEnter::Fallback(()))
            }
            Err(e) => Ok(TrampEnter::VmErr(e)),
        }
    }

    /// Cold fallback for [`Self::vm_exec_call_memo`] when `vm_tramp_try_user_fn`
    /// declines a `!is_memo_pure` `UserFunction` (wrong arity, `*args`/`**kwargs`,
    /// frame hooks active, or trampoline-ineligible callee).
    ///
    /// Outlined so `vm_exec_call_memo` stays well below LLVM's inlining cost
    /// threshold and keeps `Value::clone` inlined inside `vm_tramp_try_user_fn`'s
    /// positional argument copy loop (#4248).
    #[cold]
    #[inline(never)]
    fn vm_exec_call_memo_fallback(
        &mut self,
        code: &crate::bytecode::FnCode,
        func_reg: u32,
        argc: u8,
        f: Rc<pyrust_core::UserFunction>,
        st: &mut UnwindState,
    ) -> Result<TrampEnter<()>> {
        match self.call_positional_cached(
            st.regs,
            *st.num_locals,
            func_reg,
            argc,
            Value::user_function(f),
            code,
            *st.pc - 1,
            PositionalCallCacheProbe::Probed(BuiltinCallProbe::Uncacheable),
        ) {
            Ok(v) => {
                st.regs[func_reg as usize] = v;
                Ok(TrampEnter::Fallback(()))
            }
            Err(e) => Ok(TrampEnter::VmErr(e)),
        }
    }

    /// Execute `Insn::CallMemo` (#4216, #4248): when the callee is a non-builtin
    /// `UserFunction` with `!is_memo_pure`, bypasses `vm_read`, `Value::kind`,
    /// and `probe_memoized_call` and dispatches straight into
    /// `vm_tramp_try_user_fn`.
    #[inline(never)]
    fn vm_exec_call_memo(
        &mut self,
        code: &crate::bytecode::FnCode,
        func_reg: u32,
        argc: u8,
        st: &mut UnwindState,
    ) -> Result<TrampEnter<()>> {
        let bypass_fn = match st.regs[func_reg as usize]
            .as_some()
            .and_then(Value::as_opaque)
        {
            Some(pyrust_core::Opaque::UserFunction(f))
                if !f.is_memo_pure.get()
                    && !matches!(f.kind, pyrust_core::UserFunctionKind::Builtin(_)) =>
            {
                Some(Rc::clone(f))
            }
            _ => None,
        };
        if let Some(f) = bypass_fn {
            return match self.vm_tramp_try_user_fn(func_reg, argc, f, st)? {
                TrampEnter::Entered => Ok(TrampEnter::Entered),
                TrampEnter::UnwindErr(err) => Ok(TrampEnter::UnwindErr(err)),
                TrampEnter::VmErr(err) => Ok(TrampEnter::VmErr(err)),
                TrampEnter::Fallback(f) => {
                    self.vm_exec_call_memo_fallback(code, func_reg, argc, f, st)
                }
            };
        }
        self.vm_exec_call_memo_probe(code, func_reg, argc, st)
    }

    /// Out-of-line memo-probing body of `Insn::CallMemo` when `is_memo_pure`
    /// is still active or the callee is not a plain `UserFunction` (#4216).
    #[inline(never)]
    fn vm_exec_call_memo_probe(
        &mut self,
        code: &crate::bytecode::FnCode,
        func_reg: u32,
        argc: u8,
        st: &mut UnwindState,
    ) -> Result<TrampEnter<()>> {
        let num_locals = *st.num_locals;
        let pc = *st.pc;
        let func_val = match vm_read(st.regs, func_reg, num_locals) {
            Ok(v) => v,
            Err(e) => return Ok(TrampEnter::VmErr(e)),
        };
        let probe = match self.probe_memoized_call(st.regs, func_reg, argc, num_locals, &func_val) {
            Ok(p) => p,
            Err(e) => return Ok(TrampEnter::VmErr(e)),
        };
        match probe {
            MemoCallProbe::Hit(result) => {
                st.regs[func_reg as usize] = result;
                Ok(TrampEnter::Fallback(()))
            }
            MemoCallProbe::Miss(key) => {
                match self.vm_tramp_try_plain(func_reg, argc, &func_val, Some(key.clone()), st)? {
                    TrampEnter::Fallback(()) => {}
                    other => return Ok(other),
                }
                match self
                    .call_memoized_miss_native(st.regs, func_reg, argc, num_locals, &func_val, key)
                {
                    Ok(v) => {
                        st.regs[func_reg as usize] = v;
                        Ok(TrampEnter::Fallback(()))
                    }
                    Err(e) => Ok(TrampEnter::VmErr(e)),
                }
            }
            MemoCallProbe::Bypass => {
                match self.vm_tramp_try_plain(func_reg, argc, &func_val, None, st)? {
                    TrampEnter::Fallback(()) => {}
                    other => return Ok(other),
                }
                match self.call_positional_cached(
                    st.regs,
                    num_locals,
                    func_reg,
                    argc,
                    func_val,
                    code,
                    pc - 1,
                    PositionalCallCacheProbe::Unprobed,
                ) {
                    Ok(v) => {
                        st.regs[func_reg as usize] = v;
                        Ok(TrampEnter::Fallback(()))
                    }
                    Err(e) => Ok(TrampEnter::VmErr(e)),
                }
            }
        }
    }

    /// Cold generator-drive return check for [`Self::vm_tramp_return`] (#4208):
    /// returns `Ok(())` if the driven generator at `gen_drive_stack.last()`
    /// consumed `value`, or hands `value` back via `Err(value)` when a nested
    /// trampolined call inside the generator is returning instead.
    #[cold]
    #[inline(never)]
    fn vm_tramp_try_gen_drive_return(
        &mut self,
        value: Value,
        st: &mut UnwindState,
    ) -> std::result::Result<(), Value> {
        if self
            .gen_drive_stack
            .last()
            .is_some_and(|g| g.tramp_floor as usize == self.tramp_stack.len())
        {
            self.vm_gen_drive_return(value, st);
            Ok(())
        } else {
            Err(value)
        }
    }

    /// Cold return path for [`Self::vm_tramp_return_slow`] when
    /// `self.vm_frame_caches` is active (`sys._getframe()` / `locals()` /
    /// tracebacks materialized a frame object).
    #[cold]
    #[inline(never)]
    fn vm_tramp_return_with_caches(&mut self, value: Value, st: &mut UnwindState) -> Option<Value> {
        let saved = self.tramp_stack.pop().unwrap();
        if saved.parked_iter_slots != NO_PARKED_ITER_SLOTS {
            self.vm_tramp_unpark_iter_slots(saved.parked_iter_slots, st.iters, st.iter_next_cache);
        }
        let detached_view = self.detach_vm_frame_view();
        let memo_key = saved.memo_key;
        Value::truncate_values(&mut self.tramp_arena, *st.tramp_active_base);
        *st.tramp_active_base = saved.saved_base;
        *st.regs = saved.saved_regs;
        *st.cells = saved.saved_cells;
        *st.pc = saved.saved_pc;
        // Restore the caller's code / locals / env BEFORE dropping the
        // detached frame view (whose `FrameOwner` keeps the callee's
        // `FnCode` alive, #2924) and finalizing any escaping frame cache
        // (#3028).
        *st.code_ptr = saved.saved_code_ptr;
        *st.num_locals = saved.saved_num_locals;
        if let Some(saved_env) = saved.saved_env {
            self.env = saved_env;
        }
        // SAFETY: `st.call_depth_cell` was obtained from `call_depth_cell()`
        // on the current OS thread at `run_bytecode_inner_impl` entry.
        unsafe { saved._depth_guard.leave_with(st.call_depth_cell) };
        drop(detached_view);
        self.finish_pop_vm_frame_view();
        if let Some(key) = memo_key {
            self.finish_memoized_call(*key, &value);
        }
        st.regs[(saved.dst & !TRAMP_DST_FOR_ITER_NEXT) as usize] = value;
        None
    }

    /// Out-of-line return path for [`Self::vm_tramp_return`] when the returning
    /// trampoline frame has parked iterator slots (loop-bearing callee or
    /// binary dunder), a cross-module `saved_env`, a `CallMemo` key, or active
    /// `vm_frame_caches` (#4208, #4216).
    ///
    /// Kept non-`#[cold]` and uses in-place scalar reads + `drop_in_place`
    /// view pop + inline iterator unparking when `vm_frame_caches.is_none()`,
    /// so loop-bearing callees (`method_loop_callee`) and cross-module returns
    /// avoid both cold-section jumps and 88 B / 48 B struct copies.
    #[inline(never)]
    fn vm_tramp_return_slow(&mut self, value: Value, st: &mut UnwindState) -> Option<Value> {
        let tramp_len = self.tramp_stack.len();
        debug_assert!(tramp_len > st.tramp_base);
        // SAFETY: `tramp_len > st.tramp_base >= 0`, so `tramp_len - 1` is in bounds.
        let top = unsafe { &*self.tramp_stack.as_ptr().add(tramp_len - 1) };
        if top.parked_iter_slots != NO_PARKED_ITER_SLOTS && top.dst & TRAMP_DST_NONPLAIN_RETURN != 0
        {
            if top.dst & TRAMP_DST_CONSTRUCTOR != 0 {
                self.vm_tramp_constructor_return(value, st);
            } else {
                self.vm_tramp_dunder_return(value, st);
            }
            return None;
        }
        if self.vm_frame_caches.is_some() {
            return self.vm_tramp_return_with_caches(value, st);
        }
        // SAFETY: `tramp_len - 1` is exclusively owned and initialized; every
        // field of `TrampFrame` is read out before shrinking `tramp_stack`.
        let (
            depth_guard,
            saved_regs,
            saved_cells,
            saved_pc,
            dst,
            saved_base,
            saved_code_ptr,
            saved_num_locals,
            saved_env,
            memo_key,
            parked_iter_slots,
        ) = unsafe {
            let frame = self.tramp_stack.as_ptr().add(tramp_len - 1);
            self.tramp_stack.set_len(tramp_len - 1);
            (
                std::ptr::read(std::ptr::addr_of!((*frame)._depth_guard)),
                std::ptr::read(std::ptr::addr_of!((*frame).saved_regs)),
                std::ptr::read(std::ptr::addr_of!((*frame).saved_cells)),
                std::ptr::read(std::ptr::addr_of!((*frame).saved_pc)),
                std::ptr::read(std::ptr::addr_of!((*frame).dst)),
                std::ptr::read(std::ptr::addr_of!((*frame).saved_base)),
                std::ptr::read(std::ptr::addr_of!((*frame).saved_code_ptr)),
                std::ptr::read(std::ptr::addr_of!((*frame).saved_num_locals)),
                std::ptr::read(std::ptr::addr_of!((*frame).saved_env)),
                std::ptr::read(std::ptr::addr_of!((*frame).memo_key)),
                std::ptr::read(std::ptr::addr_of!((*frame).parked_iter_slots)),
            )
        };
        if parked_iter_slots != NO_PARKED_ITER_SLOTS {
            let idx = (parked_iter_slots & PARKED_ITER_HANDLE_MASK) as usize;
            if self.cold.parked_iter_slots.len() != idx + 1 {
                self.cold.parked_iter_slots.truncate(idx + 1);
            }
            debug_assert_eq!(self.cold.parked_iter_slots.len(), idx + 1);
            if let Some(parked_iters) = self.cold.parked_iter_slots.pop() {
                *st.iters = parked_iters;
            }
            if parked_iter_slots & PARKED_ITER_HAS_CACHE != 0 {
                Self::vm_tramp_unpark_iter_cache(idx as u32, st.iter_next_cache);
            } else if !st.iter_next_cache.is_empty() {
                st.iter_next_cache.clear();
            }
        }
        Value::truncate_values(&mut self.tramp_arena, *st.tramp_active_base);
        *st.tramp_active_base = saved_base;
        *st.regs = saved_regs;
        *st.cells = saved_cells;
        *st.pc = saved_pc;
        *st.code_ptr = saved_code_ptr;
        *st.num_locals = saved_num_locals;
        if let Some(saved_env) = saved_env {
            self.env = saved_env;
        }
        // SAFETY: `st.call_depth_cell` was obtained from `call_depth_cell()`
        // on the current OS thread at `run_bytecode_inner_impl` entry.
        unsafe { depth_guard.leave_with(st.call_depth_cell) };
        let vlen = self.vm_frame_views.len();
        if vlen != 0 {
            // SAFETY: `vlen > 0`, so `vlen - 1` is an initialized element;
            // shrinking `len` before `drop_in_place` prevents double-drop.
            unsafe {
                let view_ptr = self.vm_frame_views.as_mut_ptr().add(vlen - 1);
                self.vm_frame_views.set_len(vlen - 1);
                debug_assert!(
                    (*view_ptr).gen_frame().is_none(),
                    "generator frame views must use the direct hot-path pop"
                );
                std::ptr::drop_in_place(view_ptr);
            }
        }
        if let Some(key) = memo_key {
            self.finish_memoized_call(*key, &value);
        }
        st.regs[(dst & !TRAMP_DST_FOR_ITER_NEXT) as usize] = value;
        None
    }

    /// Return `value` from the active frame: finalize a driven generator (#2253),
    /// pop a call-trampoline frame (#2234), or return `Some(value)` to exit the
    /// bottom VM frame.
    ///
    /// Fast path (#4208, #4216): for plain intra-module loop-free returns with
    /// no active `vm_frame_caches` or `CallMemo` key, reads only the scalar
    /// fields directly out of the popped `TrampFrame` and drops `VmFrameView`
    /// in place. Constructor returns (`TRAMP_DST_CONSTRUCTOR`) dispatch
    /// directly to non-`#[cold]` [`Self::vm_tramp_constructor_return`] without
    /// bouncing through [`Self::vm_tramp_return_slow`].
    #[inline(always)]
    fn vm_tramp_return(&mut self, mut value: Value, st: &mut UnwindState) -> Option<Value> {
        if self.gen_drive_stack.len() > st.gen_base {
            match self.vm_tramp_try_gen_drive_return(value, st) {
                Ok(()) => return None,
                Err(v) => value = v,
            }
        }
        let tramp_len = self.tramp_stack.len();
        if tramp_len > st.tramp_base {
            // SAFETY: `tramp_len > st.tramp_base >= 0`, so `tramp_len - 1` is in bounds.
            let top = unsafe { &*self.tramp_stack.as_ptr().add(tramp_len - 1) };
            if top.parked_iter_slots != NO_PARKED_ITER_SLOTS {
                if top.dst & TRAMP_DST_CONSTRUCTOR != 0 {
                    self.vm_tramp_constructor_return(value, st);
                    return None;
                }
                return self.vm_tramp_return_slow(value, st);
            }
            if top.saved_env.is_some() || top.memo_key.is_some() || self.vm_frame_caches.is_some() {
                return self.vm_tramp_return_slow(value, st);
            }
            debug_assert_eq!(top.dst & TRAMP_DST_NONPLAIN_RETURN, 0);
            // SAFETY: `top` is exclusively owned, `saved_env` and `memo_key`
            // are verified `None` (no drop needed), and `tramp_frame_fields`
            // enforces field exhaustiveness at compile time.
            let (
                depth_guard,
                saved_regs,
                saved_cells,
                saved_pc,
                dst,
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
                    std::ptr::read(std::ptr::addr_of!((*frame).dst)),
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
            // Pop and drop the callee's `VmFrameView` in place AFTER restoring
            // `code_ptr` (#2924); `vm_frame_caches` is verified `None`, so no
            // locals sync or cache truncation applies.
            let vlen = self.vm_frame_views.len();
            if vlen != 0 {
                // SAFETY: `vlen > 0`, so `vlen - 1` is an initialized element;
                // shrinking `len` before `drop_in_place` prevents double-drop.
                unsafe {
                    let view_ptr = self.vm_frame_views.as_mut_ptr().add(vlen - 1);
                    self.vm_frame_views.set_len(vlen - 1);
                    debug_assert!(
                        (*view_ptr).gen_frame().is_none(),
                        "generator frame views must use the direct hot-path pop"
                    );
                    std::ptr::drop_in_place(view_ptr);
                }
            }
            st.regs[(dst & !TRAMP_DST_FOR_ITER_NEXT) as usize] = value;
            return None;
        }
        Some(value)
    }

    /// Pop the special-return frame on top of `tramp_stack` and restore its
    /// caller exactly as [`Self::vm_tramp_return`] does, returning the frame's
    /// flagged `dst`.
    #[inline(always)]
    fn vm_tramp_pop_special_frame(&mut self, st: &mut UnwindState) -> u32 {
        let saved = self.tramp_stack.pop().unwrap();
        if saved.parked_iter_slots < SPECIAL_RETURN_NO_PARKED_ITER_SLOTS {
            self.vm_tramp_unpark_iter_slots(saved.parked_iter_slots, st.iters, st.iter_next_cache);
        }
        debug_assert!(saved.memo_key.is_none());
        let detached_view = self.detach_vm_frame_view();
        Value::truncate_values(&mut self.tramp_arena, *st.tramp_active_base);
        *st.tramp_active_base = saved.saved_base;
        *st.regs = saved.saved_regs;
        *st.cells = saved.saved_cells;
        *st.pc = saved.saved_pc;
        *st.code_ptr = saved.saved_code_ptr;
        *st.num_locals = saved.saved_num_locals;
        if let Some(saved_env) = saved.saved_env {
            self.env = saved_env;
        }
        // SAFETY: `st.call_depth_cell` was obtained from `call_depth_cell()` on
        // the current OS thread at `run_bytecode_inner_impl` entry.
        unsafe { saved._depth_guard.leave_with(st.call_depth_cell) };
        drop(detached_view);
        self.finish_pop_vm_frame_view();
        saved.dst
    }

    /// Return from the binary-operator dunder frame (#3572) or `ForIter`
    /// `__next__` frame (#3682) on top of `tramp_stack`, entered by
    /// [`Self::vm_tramp_try_user_dunder`] / `exec_for_iter_user`.
    ///
    /// Restores the caller exactly as [`Self::vm_tramp_return`] does and
    /// stores the value into the frame's unflagged `dst`, except that a
    /// binary dunder's `NotImplemented` is not the operator's value: the
    /// forward dunder declined, so the caller's `BinOp` must continue with
    /// the reflected dunder and the operator's fallback (or `TypeError`).
    /// Like a constructor frame's error, that is handed to the dispatch
    /// loop's out-of-range-`pc` branch ([`VM_PC_PENDING_BINARY_RESUME`],
    /// resume pc in `cold.pending_binary_resume`), where the caller's frame
    /// state is live.
    #[inline(never)]
    fn vm_tramp_dunder_return(&mut self, value: Value, st: &mut UnwindState) {
        let dst = self.vm_tramp_pop_special_frame(st);
        if dst & TRAMP_DST_BINARY_DUNDER != 0 && value.is_not_implemented() {
            debug_assert!(self.cold.pending_binary_resume.is_none());
            self.cold.pending_binary_resume = Some(*st.pc);
            *st.pc = VM_PC_PENDING_BINARY_RESUME;
            return;
        }
        st.regs[(dst & !TRAMP_DST_SPECIAL_RETURN) as usize] = value;
    }

    /// A `StopIteration` (or subclass) is unwinding out of the `ForIter`
    /// `__next__` frame on top of `tramp_stack` (#3682): the iterator is
    /// exhausted, which ends the caller's `for` loop rather than raising
    /// (PEP 479 covers generator bodies only). Pops the frame like a return
    /// and yields the loop's exit pc for [`UnwindOutcome::Continue`].
    ///
    /// The exception is dropped unseen, as the native `__next__` call's
    /// would be, together with the traceback frames its unwind recorded so
    /// far (a helper that raised it inside `__next__`), so they cannot leak
    /// into the next unrelated exception, as a catching handler resets them.
    #[cold]
    #[inline(never)]
    fn vm_for_iter_next_exhausted(&mut self, err: PyError, st: &mut UnwindState) -> usize {
        drop(err);
        pyrust_core::reset_captured_error_frames();
        self.vm_tramp_pop_special_frame(st);
        // SAFETY: `code_ptr` was just restored to the caller's live `FnCode`.
        let code: &crate::bytecode::FnCode = unsafe { &**st.code_ptr };
        let exit = match code.insns.get((*st.pc).wrapping_sub(1)) {
            Some(crate::bytecode::Insn::ForIter(_, _, offset)) => vm_jump_pc(*st.pc, *offset, code),
            _ => Err(PyError::runtime(
                "ForIter __next__ frame returned to a non-ForIter instruction".to_string(),
            )),
        };
        match exit {
            Ok(exit_pc) => exit_pc,
            // Malformed bytecode only: raise at the caller's `ForIter`.
            Err(error) => {
                debug_assert!(self.cold.pending_caller_raise.is_none());
                self.cold.pending_caller_raise = Some((error, *st.pc));
                VM_PC_PENDING_RAISE
            }
        }
    }

    /// Cold error path when a trampolined `__init__` returned a non-`None`
    /// value (#3567, #4216): drops the constructed instance and schedules
    /// CPython's `TypeError` at the caller's call site via
    /// [`VM_PC_PENDING_RAISE`].
    #[cold]
    #[inline(never)]
    fn vm_tramp_constructor_non_none_return(
        &mut self,
        value: Value,
        instance: Value,
        st: &mut UnwindState,
    ) {
        drop(instance);
        let err = pyrust_core::type_err!(&format!(
            "__init__() should return None, not '{}'",
            pyrust_core::builtin_type_name(&value),
        ));
        debug_assert!(self.cold.pending_caller_raise.is_none());
        self.cold.pending_caller_raise = Some((err, *st.pc));
        *st.pc = VM_PC_PENDING_RAISE;
    }

    /// Cold constructor-return path when `self.vm_frame_caches` is active
    /// (#4216): flushes materialized frame locals before releasing registers.
    #[cold]
    #[inline(never)]
    fn vm_tramp_constructor_return_with_caches(&mut self, value: Value, st: &mut UnwindState) {
        let saved = self.tramp_stack.pop().unwrap();
        if saved.parked_iter_slots < SPECIAL_RETURN_NO_PARKED_ITER_SLOTS {
            self.vm_tramp_unpark_iter_slots(saved.parked_iter_slots, st.iters, st.iter_next_cache);
        }
        debug_assert!(saved.memo_key.is_none());
        let instance_slot = *st.tramp_active_base + st.regs.len();
        debug_assert_eq!(self.tramp_arena.len(), instance_slot + 1);
        let instance = self.tramp_arena.pop().unwrap();
        let detached_view = self.detach_vm_frame_view();
        Value::truncate_values(&mut self.tramp_arena, *st.tramp_active_base);
        *st.tramp_active_base = saved.saved_base;
        *st.regs = saved.saved_regs;
        *st.cells = saved.saved_cells;
        *st.pc = saved.saved_pc;
        *st.code_ptr = saved.saved_code_ptr;
        *st.num_locals = saved.saved_num_locals;
        if let Some(saved_env) = saved.saved_env {
            self.env = saved_env;
        }
        // SAFETY: `st.call_depth_cell` was obtained from `call_depth_cell()` on
        // the current OS thread at `run_bytecode_inner_impl` entry.
        unsafe { saved._depth_guard.leave_with(st.call_depth_cell) };
        drop(detached_view);
        self.finish_pop_vm_frame_view();
        if !value.is_none() {
            self.vm_tramp_constructor_non_none_return(value, instance, st);
            return;
        }
        st.regs[(saved.dst & !TRAMP_DST_CONSTRUCTOR) as usize] = instance;
    }

    /// Return from the constructor frame on top of `tramp_stack`, entered by
    /// [`Self::vm_tramp_try_plain_class_init`] (#3567, #4216).
    ///
    /// Dispatched directly from [`Self::vm_tramp_return`] (non-`#[cold]`) and
    /// uses in-place scalar reads + `drop_in_place` view pop when
    /// `vm_frame_caches.is_none()`, avoiding both chained cold hops and 88 B /
    /// 48 B frame copies.
    #[inline(never)]
    fn vm_tramp_constructor_return(&mut self, value: Value, st: &mut UnwindState) {
        if self.vm_frame_caches.is_some() {
            self.vm_tramp_constructor_return_with_caches(value, st);
            return;
        }
        let tramp_len = self.tramp_stack.len();
        debug_assert!(tramp_len > st.tramp_base);
        // SAFETY: `tramp_len - 1` is exclusively owned and initialized;
        // constructor frames always store `memo_key == None` (no drop needed),
        // and all other fields are read out before shrinking `tramp_stack`.
        let (
            depth_guard,
            saved_regs,
            saved_cells,
            saved_pc,
            dst,
            saved_base,
            saved_code_ptr,
            saved_num_locals,
            saved_env,
            parked_iter_slots,
        ) = unsafe {
            let frame = self.tramp_stack.as_ptr().add(tramp_len - 1);
            self.tramp_stack.set_len(tramp_len - 1);
            debug_assert!((*frame).memo_key.is_none());
            (
                std::ptr::read(std::ptr::addr_of!((*frame)._depth_guard)),
                std::ptr::read(std::ptr::addr_of!((*frame).saved_regs)),
                std::ptr::read(std::ptr::addr_of!((*frame).saved_cells)),
                std::ptr::read(std::ptr::addr_of!((*frame).saved_pc)),
                std::ptr::read(std::ptr::addr_of!((*frame).dst)),
                std::ptr::read(std::ptr::addr_of!((*frame).saved_base)),
                std::ptr::read(std::ptr::addr_of!((*frame).saved_code_ptr)),
                std::ptr::read(std::ptr::addr_of!((*frame).saved_num_locals)),
                std::ptr::read(std::ptr::addr_of!((*frame).saved_env)),
                std::ptr::read(std::ptr::addr_of!((*frame).parked_iter_slots)),
            )
        };
        if parked_iter_slots < SPECIAL_RETURN_NO_PARKED_ITER_SLOTS {
            self.vm_tramp_unpark_iter_slots(parked_iter_slots, st.iters, st.iter_next_cache);
        }
        let instance_slot = *st.tramp_active_base + st.regs.len();
        debug_assert_eq!(self.tramp_arena.len(), instance_slot + 1);
        // SAFETY: `tramp_arena.len() == instance_slot + 1`, so `instance_slot`
        // holds the initialized constructed instance pushed above `num_regs`.
        let instance = unsafe {
            self.tramp_arena.set_len(instance_slot);
            std::ptr::read(self.tramp_arena.as_ptr().add(instance_slot))
        };
        Value::truncate_values(&mut self.tramp_arena, *st.tramp_active_base);
        *st.tramp_active_base = saved_base;
        *st.regs = saved_regs;
        *st.cells = saved_cells;
        *st.pc = saved_pc;
        *st.code_ptr = saved_code_ptr;
        *st.num_locals = saved_num_locals;
        if let Some(saved_env) = saved_env {
            self.env = saved_env;
        }
        // SAFETY: `st.call_depth_cell` was obtained from `call_depth_cell()` on
        // the current OS thread at `run_bytecode_inner_impl` entry.
        unsafe { depth_guard.leave_with(st.call_depth_cell) };
        let vlen = self.vm_frame_views.len();
        if vlen != 0 {
            // SAFETY: `vlen > 0`, so `vlen - 1` is an initialized element;
            // shrinking `len` before `drop_in_place` prevents double-drop.
            unsafe {
                let view_ptr = self.vm_frame_views.as_mut_ptr().add(vlen - 1);
                self.vm_frame_views.set_len(vlen - 1);
                debug_assert!(
                    (*view_ptr).gen_frame().is_none(),
                    "generator frame views must use the direct hot-path pop"
                );
                std::ptr::drop_in_place(view_ptr);
            }
        }
        if !value.is_none() {
            self.vm_tramp_constructor_non_none_return(value, instance, st);
            return;
        }
        st.regs[(dst & !TRAMP_DST_CONSTRUCTOR) as usize] = instance;
    }

    /// Driven generator returned (`return` / fell off the end): mark it
    /// exhausted, restore its consumer, and jump to the `ForIter` exit PC.
    #[inline(always)]
    fn vm_gen_drive_return(&mut self, value: Value, st: &mut UnwindState) {
        let mut gd = self.vm_gen_drive_pop();
        if gd.exit_pc == GEN_DRIVE_EXIT_CALL {
            self.vm_gen_drive_call_return(gd, value, st);
            return;
        }
        gd.gframe.done = true;
        gd.gframe.fast_resumable.set(0);
        gd.gframe.last_return_value = Some(value);
        if gd
            .gframe
            .cold
            .get_mut()
            .as_ref()
            .is_some_and(|c| c.frame_cache.is_some())
        {
            self.sync_top_generator_frame_cache_if_present();
        }
        self.vm_gen_drive_pop_frame_view();
        *st.regs = gd.saved_regs;
        *st.cells = gd.saved_cells;
        *st.pc = gd.exit_pc;
        *st.code_ptr = gd.saved_code_ptr;
        *st.num_locals = gd.saved_num_locals;
        if let Some(saved_env) = gd.saved_env {
            self.env = saved_env;
        }
        if gd.gframe.code.num_iters != 0 {
            *st.iters = std::mem::take(&mut gd.gframe.iters);
            if gd.parked_iter_cache != NO_PARKED_ITER_CACHE {
                Self::vm_gen_drive_unpark_iter_cache(gd.parked_iter_cache, st.iter_next_cache);
            } else if !st.iter_next_cache.is_empty() {
                st.iter_next_cache.clear();
            }
        }
        debug_assert!(st.exc_handlers.is_empty());
        *st.tramp_active_base = gd.saved_base;
        if self.vm_hooks_flags & VM_HOOK_FINALIZER_ARMED != 0 {
            gd.gframe.release_locals();
        }
        let boxed: Box<dyn std::any::Any> = gd.gframe;
        *gd.state_rc.borrow_mut() = boxed;
        unsafe { gd._depth_guard.leave_with(st.call_depth_cell) };
    }

    /// A generator driven by a `next(g)` / `next(g, default)` / `g.send(v)`
    /// call (#3638) returned: finish it as `resume_generator_with_exc` does
    /// for a native resume, restore the caller after its call instruction, and
    /// hand the call its result. That is the default when there is one;
    /// otherwise `StopIteration(value)` is raised at the call site, through
    /// the dispatch loop's out-of-range-`pc` branch ([`VM_PC_PENDING_RAISE`]),
    /// exactly like a constructor frame's error, so the return path keeps its
    /// error-free signature.
    #[inline(never)]
    fn vm_gen_drive_call_return(
        &mut self,
        mut gd: GenDriveFrame,
        value: Value,
        st: &mut UnwindState,
    ) {
        gd.gframe.done = true;
        gd.gframe.fast_resumable.set(0);
        gd.gframe.last_return_value = Some(value.clone());
        let has_frame_cache = gd
            .gframe
            .cold
            .get_mut()
            .as_ref()
            .is_some_and(|c| c.frame_cache.is_some());
        if has_frame_cache {
            self.sync_top_generator_frame_cache_if_present();
        }
        self.vm_gen_drive_pop_frame_view();
        *st.regs = gd.saved_regs;
        *st.cells = gd.saved_cells;
        *st.pc = gd.saved_pc;
        *st.code_ptr = gd.saved_code_ptr;
        *st.num_locals = gd.saved_num_locals;
        if let Some(saved_env) = gd.saved_env {
            self.env = saved_env;
        }
        if gd.gframe.code.num_iters != 0 {
            *st.iters = std::mem::take(&mut gd.gframe.iters);
            if gd.parked_iter_cache != NO_PARKED_ITER_CACHE {
                Self::vm_gen_drive_unpark_iter_cache(gd.parked_iter_cache, st.iter_next_cache);
            } else if !st.iter_next_cache.is_empty() {
                st.iter_next_cache.clear();
            }
        }
        debug_assert!(st.exc_handlers.is_empty());
        *st.tramp_active_base = gd.saved_base;
        if has_frame_cache {
            self.link_finished_generator_frame_back(&gd.gframe);
        }
        if self.vm_hooks_flags & VM_HOOK_FINALIZER_ARMED != 0 {
            gd.gframe.release_locals();
        }
        let boxed: Box<dyn std::any::Any> = gd.gframe;
        *gd.state_rc.borrow_mut() = boxed;
        unsafe { gd._depth_guard.leave_with(st.call_depth_cell) };
        if !gd.call_default.is_unset() {
            st.regs[gd.dst as usize] = gd.call_default;
            return;
        }
        // CPython: a `None` return raises `StopIteration()` with empty args.
        let args = if value.is_none() {
            Vec::new()
        } else {
            vec![value]
        };
        let err = self
            .generator_completion_error(args)
            .unwrap_or_else(|error| error);
        debug_assert!(self.cold.pending_caller_raise.is_none());
        self.cold.pending_caller_raise = Some((err, *st.pc));
        *st.pc = VM_PC_PENDING_RAISE;
    }

    /// Canonical `next(g)` / `next(g, default)` (#3638, #4133). A plain
    /// generator resumes on the generator trampoline under a single cell
    /// borrow; a finished one hands back the default without building the
    /// `StopIteration` the builtin would discard.
    #[inline(never)]
    fn vm_exec_next_call(
        &mut self,
        func_reg: crate::bytecode::Reg,
        argc: u8,
        st: &mut UnwindState,
    ) -> Result<NextCallOutcome> {
        if self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS != 0 {
            return Ok(NextCallOutcome::Generic);
        }
        let base = func_reg as usize + 1;
        let state_rc = match st.regs[base].as_some().map(Value::kind) {
            Some(ValueKind::Generator(state))
                if state.kind() == pyrust_core::GeneratorKind::Generator =>
            {
                Rc::clone(state)
            }
            _ => return Ok(NextCallOutcome::Generic),
        };
        let call_default = if argc == 2 {
            match st.regs[base + 1].as_some() {
                Some(default) => default.clone(),
                None => return Ok(NextCallOutcome::Generic),
            }
        } else {
            Value::unset()
        };
        match self.vm_try_enter_gen_drive_impl(
            state_rc,
            None,
            call_default,
            func_reg,
            GEN_DRIVE_EXIT_CALL,
            st,
        )? {
            GenDriveEnter::Entered => Ok(NextCallOutcome::Driving),
            GenDriveEnter::Exhausted if argc == 2 => {
                Ok(NextCallOutcome::Done(st.regs[base + 1].clone()))
            }
            GenDriveEnter::Exhausted | GenDriveEnter::Fallback(_) => Ok(NextCallOutcome::Generic),
        }
    }

    /// `g.send(v)` on a plain generator (#3638, #4133): resume it on the
    /// generator trampoline under a single cell borrow with `v` delivered to
    /// its suspended `yield`. `Ok(false)` leaves the call to the generic
    /// method path.
    #[inline(never)]
    fn vm_try_enter_send_drive(
        &mut self,
        dst: crate::bytecode::Reg,
        obj: crate::bytecode::Reg,
        arg: crate::bytecode::Reg,
        st: &mut UnwindState,
    ) -> Result<bool> {
        if self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS != 0 {
            return Ok(false);
        }
        let Some(sent) = st.regs[arg as usize].as_some().cloned() else {
            return Ok(false);
        };
        let state_rc = match st.regs[obj as usize].as_some().map(Value::kind) {
            Some(ValueKind::Generator(state))
                if state.kind() == pyrust_core::GeneratorKind::Generator =>
            {
                Rc::clone(state)
            }
            _ => return Ok(false),
        };
        match self.vm_try_enter_gen_drive_impl(
            state_rc,
            Some(sent),
            Value::unset(),
            dst,
            GEN_DRIVE_EXIT_CALL,
            st,
        )? {
            GenDriveEnter::Entered => Ok(true),
            GenDriveEnter::Exhausted | GenDriveEnter::Fallback(_) => Ok(false),
        }
    }

    /// Bound `send = g.send; send(v)` on a plain generator (#4141): resume the
    /// captured generator on the generator trampoline under a single cell borrow
    /// with `v` delivered to its suspended `yield`. `Ok(false)` leaves the call
    /// to the generic bound-method path.
    #[inline(never)]
    fn vm_try_enter_bound_send_drive(
        &mut self,
        func_reg: crate::bytecode::Reg,
        arg_reg: crate::bytecode::Reg,
        state_ptr: *const std::cell::RefCell<Box<dyn std::any::Any>>,
        st: &mut UnwindState,
    ) -> Result<bool> {
        if self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS != 0 {
            return Ok(false);
        }
        let Some(sent) = st.regs[arg_reg as usize].as_some().cloned() else {
            return Ok(false);
        };
        // SAFETY: `st.regs[func_reg]` holds the live `Rc<BuiltinState>` for
        // `state_ptr` and is not mutated until the generator yields or returns.
        let state_ref = unsafe { &*state_ptr };
        let Some(state_rc) =
            crate::interpreter::DirectBoundMethod::extract_bound_plain_generator_send(state_ref)
        else {
            return Ok(false);
        };
        match self.vm_try_enter_gen_drive_impl(
            state_rc,
            Some(sent),
            Value::unset(),
            func_reg,
            GEN_DRIVE_EXIT_CALL,
            st,
        )? {
            GenDriveEnter::Entered => Ok(true),
            GenDriveEnter::Exhausted | GenDriveEnter::Fallback(_) => Ok(false),
        }
    }

    /// Cold helper for [`Self::vm_gen_drive_yield`] when `fast_resumable != 2`
    /// (first yield from `pc == 0`, materialized `gi_frame`, or a `YieldFrom`-
    /// bearing generator with `fast_resumable == 1`): updates `fast_resumable`
    /// (`2` when `code.insns` has zero `YieldFrom` instructions, `1` when
    /// `YieldFrom` exists elsewhere in `code`, `0` when suspending at
    /// `YieldFrom` or with materialized `frame_cache`) and syncs any
    /// materialized `frame_cache` out of line so `run_bytecode_inner_impl`'s
    /// `Insn::Yield` arm stays compact.
    #[cold]
    #[inline(never)]
    fn vm_gen_drive_yield_sync_cold(&mut self, len: usize, resume_pc: usize) {
        let has_fc =
            {
                // SAFETY: `len` is the initialized top element of `gen_drive_stack`.
                let top = unsafe { &mut *self.gen_drive_stack.as_mut_ptr().add(len) };
                if top.gframe.fast_resumable.get() == 1 {
                    debug_assert!(
                        !top.gframe
                            .cold
                            .get_mut()
                            .as_ref()
                            .is_some_and(|c| c.frame_cache.is_some()),
                        "fast_resumable must be cleared whenever frame_cache is materialized"
                    );
                    if resume_pc == 0
                        || matches!(
                            top.gframe.code.insns.get(resume_pc),
                            Some(crate::bytecode::Insn::YieldFrom { .. })
                        )
                    {
                        top.gframe.fast_resumable.set(0);
                    }
                    false
                } else {
                    let has_fc = top
                        .gframe
                        .cold
                        .get_mut()
                        .as_ref()
                        .is_some_and(|c| c.frame_cache.is_some());
                    if !has_fc
                        && resume_pc != 0
                        && !matches!(
                            top.gframe.code.insns.get(resume_pc),
                            Some(crate::bytecode::Insn::YieldFrom { .. })
                        )
                    {
                        let has_yield_from =
                            top.gframe.code.insns.iter().any(|insn| {
                                matches!(insn, crate::bytecode::Insn::YieldFrom { .. })
                            });
                        top.gframe
                            .fast_resumable
                            .set(if has_yield_from { 1 } else { 2 });
                    }
                    has_fc
                }
            };
        if has_fc {
            self.sync_top_generator_frame_cache_if_present();
        }
    }

    /// Driven generator suspended (`Yield` / `YieldFrom`, #2253 / #2338 / #4133):
    /// read fields directly from the top `GenDriveFrame` slot (no full-struct
    /// pop copy), skip `cold` and `code.insns.get(resume_pc)` entirely when
    /// `fast_resumable == 2` (`YieldFrom`-free generator with no materialized
    /// `gi_frame`), swap `iters` in place only when `num_iters != 0`, and
    /// deliver `yielded` to the consumer's destination register.
    #[inline(always)]
    fn vm_gen_drive_yield(
        &mut self,
        yielded: Value,
        resume_pc: usize,
        yield_dst: crate::bytecode::Reg,
        suspended_pc: u32,
        st: &mut UnwindState,
    ) {
        let len = self
            .gen_drive_stack
            .len()
            .checked_sub(1)
            .expect("vm_gen_drive_yield on an empty gen_drive_stack");
        // Persist resume metadata and check `fast_resumable == 2` (#4167, #4232).
        // `2` proves no `frame_cache` was materialized during this step AND
        // `code.insns` contains zero `YieldFrom` instructions, skipping both
        // `cold` and `code.insns.get(resume_pc)` on the hot yield path.
        let need_cold_sync = {
            // SAFETY: `len` is the initialized top element of `gen_drive_stack`.
            let top = unsafe { &mut *self.gen_drive_stack.as_mut_ptr().add(len) };
            top.gframe.pc = resume_pc;
            top.gframe.yield_dst = yield_dst;
            top.gframe.suspended_pc = suspended_pc;
            if top.gframe.fast_resumable.get() == 2 {
                debug_assert!(resume_pc != 0);
                debug_assert!(
                    !top.gframe
                        .cold
                        .get_mut()
                        .as_ref()
                        .is_some_and(|c| c.frame_cache.is_some()),
                    "fast_resumable must be cleared whenever frame_cache is materialized"
                );
                debug_assert!(
                    !top.gframe
                        .code
                        .insns
                        .iter()
                        .any(|insn| matches!(insn, crate::bytecode::Insn::YieldFrom { .. })),
                    "fast_resumable == 2 requires zero YieldFrom instructions"
                );
                false
            } else {
                true
            }
        };
        if need_cold_sync {
            self.vm_gen_drive_yield_sync_cold(len, resume_pc);
        }
        self.vm_gen_drive_pop_frame_view();
        // SAFETY: the slot at `len` is the initialized top frame. `set_len`
        // transfers ownership to the field reads below; every non-Copy field
        // (`_depth_guard`, `state_rc`, `gframe`, `call_default`, `saved_env`)
        // is read and consumed/dropped exactly once.
        let (state_rc, gframe, dst_reg, call_default, saved_env, depth_guard) = unsafe {
            use std::ptr::{addr_of, read};
            self.gen_drive_stack.set_len(len);
            let top = self.gen_drive_stack.as_ptr().add(len);
            let depth_guard = read(addr_of!((*top)._depth_guard));
            let state_rc = read(addr_of!((*top).state_rc));
            let mut gframe = read(addr_of!((*top).gframe));
            *st.regs = read(addr_of!((*top).saved_regs));
            *st.cells = read(addr_of!((*top).saved_cells));
            *st.pc = read(addr_of!((*top).saved_pc));
            let call_default = read(addr_of!((*top).call_default));
            let dst_reg = read(addr_of!((*top).dst)) as usize;
            *st.tramp_active_base = read(addr_of!((*top).saved_base));
            *st.code_ptr = read(addr_of!((*top).saved_code_ptr));
            *st.num_locals = read(addr_of!((*top).saved_num_locals));
            let saved_env = read(addr_of!((*top).saved_env));
            let parked_iter_cache = read(addr_of!((*top).parked_iter_cache));
            // `exit_pc` and `tramp_floor` are `Copy` and unused on yield.
            if gframe.code.num_iters != 0 {
                std::mem::swap(st.iters, &mut gframe.iters);
                if parked_iter_cache != NO_PARKED_ITER_CACHE || !st.iter_next_cache.is_empty() {
                    Self::vm_gen_drive_restore_iter_cache(parked_iter_cache, st.iter_next_cache);
                }
            }
            (
                state_rc,
                gframe,
                dst_reg,
                call_default,
                saved_env,
                depth_guard,
            )
        };
        debug_assert!(st.exc_handlers.is_empty());
        if let Some(saved_env) = saved_env {
            self.env = saved_env;
        }
        let boxed: Box<dyn std::any::Any> = gframe;
        let prev = {
            let mut slot = state_rc.borrow_mut();
            std::mem::replace(&mut *slot, boxed)
        };
        debug_assert!(prev.is::<GenDriving>());
        // SAFETY: `vm_try_enter_gen_drive_impl` placed ZST `Box<GenDriving>`
        // (zero allocation, no `Drop`) into `state_rc`. Checking its dangling
        // ZST data pointer lets us forget it without an indirect `<dyn Any>`
        // `drop_in_place` vtable call + dealloc check on every yield.
        if std::ptr::eq(
            (&*prev as *const dyn std::any::Any).cast::<()>(),
            std::ptr::NonNull::<GenDriving>::dangling()
                .as_ptr()
                .cast::<()>(),
        ) {
            std::mem::forget(prev);
        } else {
            drop(prev);
        }
        unsafe { depth_guard.leave_with(st.call_depth_cell) };
        drop(call_default);
        st.regs[dst_reg] = yielded;
    }

    /// Build a native `FrameOutcome::Yielded` suspension, splitting PEP 3134
    /// exception state at this frame's base depths.
    #[allow(clippy::too_many_arguments)]
    fn vm_native_yield(
        &mut self,
        yielded: Value,
        resume_pc: usize,
        yield_dst: crate::bytecode::Reg,
        suspended_pc: u32,
        exc_ctx_frame_base: usize,
        exc_saved_active_frame_base: usize,
        iters: &mut ItersBuf,
        exc_handlers: &mut ExcHandlersBuf,
    ) -> FrameOutcome {
        let saved_handled_slice: HandledExcBuf =
            self.handled_exc_stack.split_off(exc_ctx_frame_base).into();
        let saved_exc_saved_active = self.exc_saved_active.split_off(exc_saved_active_frame_base);
        let saved_active = self.active_exception.take();
        FrameOutcome::Yielded {
            value: yielded,
            saved: Box::new(GenSaveState {
                iters: std::mem::take(iters),
                exc_handlers: std::mem::take(exc_handlers),
                pc: resume_pc,
                handled_exc_slice: saved_handled_slice,
                active_exception: saved_active,
                exc_saved_active_slice: saved_exc_saved_active,
                yield_dst,
                suspended_pc,
            }),
        }
    }
}
