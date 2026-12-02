/// Does a dict's ordered string-key shape match a cached `f(**kwargs)` site?
#[inline]
fn dict_keys_match(d: &Value, keyset: &[Box<str>]) -> bool {
    d.dict_with(|dict| {
        if dict.len() != keyset.len() {
            return false;
        }
        for (key, expected) in dict.keys().zip(keyset.iter()) {
            match key {
                pyrust_core::PyKey::Str(s) if s.as_str() == Some(expected.as_ref()) => {}
                _ => return false,
            }
        }
        true
    })
    .unwrap_or(false)
}

pub(super) enum MemoCallProbe {
    Bypass,
    Hit(Value),
    Miss(MemoKey),
}

pub(super) type BuiltinVectorcallDispatch = crate::builtin_registry::BuiltinFastDispatchFn;

#[derive(Clone, Copy)]
pub(super) enum BuiltinCallCacheMiss {
    Registry,
    /// A class reached a site that already cached some other callee. Such a
    /// polymorphic site keeps the generic construction tail: resolving a
    /// plain-class plan per distinct class would cost more than it saves.
    Class,
    /// The first class observed at a still-empty site; the only miss that may
    /// install a plain-class construction plan (issue #3383).
    FirstClass,
    /// A bound built-in method reached a site whose cached entry did not match
    /// its object identity or method/receiver shape (issue #3678).
    BoundMethod,
}

/// Execution-free result of the single call-site cache probe.
///
/// Not `Copy`: a plain-class token shares ownership of its plan so the
/// consumer never reads the call-site cache a second time.
#[derive(Clone)]
pub(super) enum BuiltinCallProbe {
    Uncacheable,
    Vector(BuiltinVectorcallDispatch),
    Expanded(crate::builtin_registry::BuiltinDispatchFn),
    /// The callee is a bound built-in method matching this site's cached
    /// direct dispatch handle (issue #3678).
    BoundMethod(crate::interpreter::DirectBoundMethod),
    ClassAfterPrimitiveMiss,
    /// The callee is the plain class this site cached a construction plan
    /// for. The consumer validates the plan's stamp immediately before use.
    PlainClass(Rc<super::calls::PlainClassPlan>),
    EligibleMiss(BuiltinCallCacheMiss),
}

/// Plain `Call` carries an already-probed token. `CallMemo` bypasses have not
/// visited this independent cache and request exactly one internal probe.
#[derive(Clone)]
pub(super) enum PositionalCallCacheProbe {
    Probed(BuiltinCallProbe),
    Unprobed,
}

impl Interpreter {
    /// Probe the adaptive result cache without executing the callee.
    ///
    /// An execution-free miss lets the opcode loop try its explicit frame
    /// trampoline before falling back to the native Rust call path.
    pub(super) fn probe_memoized_call(
        &mut self,
        registers: &RegSlice,
        function_register: crate::bytecode::Reg,
        argument_count: u8,
        number_of_locals: crate::bytecode::Reg,
        function: &Value,
    ) -> Result<MemoCallProbe> {
        if self.vm_hooks_flags & (VM_HOOK_TRACE | VM_HOOK_PROFILE) != 0 {
            return Ok(MemoCallProbe::Bypass);
        }
        let (function_id, positional_parameter_count) = match function.kind() {
            ValueKind::UserFunction(function) if function.is_memo_pure => {
                (function.id, function.memo_positional_parameter_count)
            }
            _ => return Ok(MemoCallProbe::Bypass),
        };
        // A raw CallMemo key contains only the supplied positional values.  If
        // a call omits a positional parameter, its result also depends on the
        // function's mutable `__defaults__` state.  Fall back to canonical call
        // binding unless every positional parameter is supplied explicitly.
        if u16::from(argument_count) != positional_parameter_count {
            return Ok(MemoCallProbe::Bypass);
        }
        if matches!(self.cold.memo_stats.get(&function_id), Some((_, _, false))) {
            return Ok(MemoCallProbe::Bypass);
        }

        let mut key_arguments: smallvec::SmallVec<[i64; 3]> =
            smallvec::SmallVec::with_capacity(argument_count as usize);
        for offset in 0..crate::bytecode::Reg::from(argument_count) {
            let argument = vm_read(registers, function_register + 1 + offset, number_of_locals)?;
            let Some(integer) = argument.as_int() else {
                return Ok(MemoCallProbe::Bypass);
            };
            key_arguments.push(integer);
        }

        let key = (function_id, key_arguments);
        if let Some(cached) = self.cold.memo_cache.get(&key) {
            let value = cached.clone();
            let stats = self
                .cold
                .memo_stats
                .entry(function_id)
                .or_insert((0, 0, true));
            stats.0 = stats.0.saturating_add(1);
            stats.1 = stats.1.saturating_add(1);
            return Ok(MemoCallProbe::Hit(value));
        }
        Ok(MemoCallProbe::Miss(key))
    }

    /// Claim a cache-miss key for one executing callee frame.
    ///
    /// `None` means an outer evaluation already owns the identical key. The
    /// nested call may still execute, but must not publish a second entry.
    #[inline]
    pub(super) fn claim_memoized_call(&mut self, key: MemoKey) -> Option<MemoKey> {
        self.cold.memo_in_flight.insert(key.clone()).then_some(key)
    }

    /// Commit a successfully completed cache-miss owner.
    #[inline]
    pub(super) fn finish_memoized_call(&mut self, key: MemoKey, result: &Value) {
        let removed = self.cold.memo_in_flight.remove(&key);
        debug_assert!(
            removed,
            "a completed memoized call must own an in-flight key"
        );

        let function_id = key.0;
        let stats = self
            .cold
            .memo_stats
            .entry(function_id)
            .or_insert((0, 0, true));
        stats.0 = stats.0.saturating_add(1);
        if stats.0 >= 128 && stats.1.saturating_mul(4) < stats.0 {
            stats.2 = false;
        }
        if stats.2
            && self.cold.memo_cache.len() < (1usize << 16)
            && (matches!(result.kind(), ValueKind::Int(_) | ValueKind::Bool(_)) || result.is_none())
        {
            self.cold.memo_cache.insert(key, result.clone());
        }
    }

    /// Cancel a cache-miss owner whose callee raised.
    #[inline]
    pub(super) fn cancel_memoized_call(&mut self, key: &MemoKey) {
        let removed = self.cold.memo_in_flight.remove(key);
        debug_assert!(
            removed,
            "an aborted memoized call must own an in-flight key"
        );
    }

    /// Execute a probed miss through the native call path after the VM
    /// trampoline gate rejected it.
    pub(super) fn call_memoized_miss_native(
        &mut self,
        registers: &RegSlice,
        function_register: crate::bytecode::Reg,
        argument_count: u8,
        number_of_locals: crate::bytecode::Reg,
        function: &Value,
        key: MemoKey,
    ) -> Result<Value> {
        let mut buffer = std::mem::take(&mut self.call_arg_buf);
        buffer.clear();
        for offset in 0..crate::bytecode::Reg::from(argument_count) {
            buffer.push(ExpandedCallArg {
                name: None,
                value: vm_read(registers, function_register + 1 + offset, number_of_locals)?,
            });
        }
        let owned_key = self.claim_memoized_call(key);
        let call_result = self.call_function_expanded(function.clone(), &buffer);
        buffer.clear();
        self.call_arg_buf = buffer;
        match call_result {
            Ok(result) => {
                if let Some(key) = owned_key {
                    self.finish_memoized_call(key, &result);
                }
                Ok(result)
            }
            Err(error) => {
                if let Some(key) = owned_key.as_ref() {
                    self.cancel_memoized_call(key);
                }
                Err(error)
            }
        }
    }

    /// Probe a positional built-in call without executing the callee.
    ///
    /// Value kinds outside the registry/class cache domain return before the
    /// RefCell borrow. Eligible values read the cache exactly once and return a
    /// copied token that is consumed only after every cache/register borrow has
    /// ended.
    #[inline]
    pub(super) fn probe_builtin_vectorcall(
        code: &crate::bytecode::FnCode,
        call_site: usize,
        function: &Value,
        arguments: &[Value],
    ) -> BuiltinCallProbe {
        Self::probe_builtin_call_cache(code, call_site, function, Some(arguments))
    }

    #[inline]
    fn cached_builtin_call_probe(
        dispatch: crate::builtin_registry::BuiltinDispatchFn,
        fast: Option<(BuiltinVectorcallDispatch, u8, u8)>,
        arguments: Option<&[Value]>,
    ) -> BuiltinCallProbe {
        if let (Some((fast, minimum, maximum)), Some(arguments)) = (fast, arguments)
            && (minimum..=maximum).contains(&(arguments.len() as u8))
            && !arguments.iter().any(Value::is_unset)
        {
            BuiltinCallProbe::Vector(fast)
        } else {
            BuiltinCallProbe::Expanded(dispatch)
        }
    }

    #[inline]
    fn probe_builtin_call_cache(
        code: &crate::bytecode::FnCode,
        call_site: usize,
        function: &Value,
        vector_arguments: Option<&[Value]>,
    ) -> BuiltinCallProbe {
        match function.kind() {
            ValueKind::BuiltinFunction(name) => {
                let cache = code.call_builtin_cache.borrow();
                match cache.get(call_site) {
                    Some(CallBuiltinCacheEntry::Cached(entry))
                        if matches!(
                            entry.key,
                            super::formatting::CallBuiltinCacheKey::RegistryName(cached_name)
                                if cached_name == name
                        ) =>
                    {
                        Self::cached_builtin_call_probe(
                            entry.dispatch,
                            entry.fast,
                            vector_arguments,
                        )
                    }
                    _ => BuiltinCallProbe::EligibleMiss(BuiltinCallCacheMiss::Registry),
                }
            }
            ValueKind::PyClass(class) => {
                let cache = code.call_builtin_cache.borrow();
                match cache.get(call_site) {
                    Some(CallBuiltinCacheEntry::Cached(entry))
                        if matches!(
                            &entry.key,
                            super::formatting::CallBuiltinCacheKey::PrimitiveClass(cached_class)
                                if cached_class.as_ptr() == std::rc::Rc::as_ptr(class)
                        ) =>
                    {
                        Self::cached_builtin_call_probe(
                            entry.dispatch,
                            entry.fast,
                            vector_arguments,
                        )
                    }
                    Some(CallBuiltinCacheEntry::PlainClass(plan)) if plan.is_for_class(class) => {
                        BuiltinCallProbe::PlainClass(Rc::clone(plan))
                    }
                    Some(CallBuiltinCacheEntry::ClassAfterPrimitiveMiss(cached_class))
                        if cached_class.as_ptr() == std::rc::Rc::as_ptr(class) =>
                    {
                        BuiltinCallProbe::ClassAfterPrimitiveMiss
                    }
                    None | Some(CallBuiltinCacheEntry::Empty) => {
                        BuiltinCallProbe::EligibleMiss(BuiltinCallCacheMiss::FirstClass)
                    }
                    _ => BuiltinCallProbe::EligibleMiss(BuiltinCallCacheMiss::Class),
                }
            }
            ValueKind::BuiltinObject { state, .. } => {
                let cache = code.call_builtin_cache.borrow();
                match cache.get(call_site) {
                    Some(CallBuiltinCacheEntry::BoundMethod(entry))
                        if entry.state_ptr.as_ptr() == std::rc::Rc::as_ptr(state)
                            || entry.handle.matches_bound_method(function) =>
                    {
                        BuiltinCallProbe::BoundMethod(entry.handle)
                    }
                    _ => {
                        if crate::interpreter::DirectBoundMethod::is_bound_builtin_method(function)
                        {
                            BuiltinCallProbe::EligibleMiss(BuiltinCallCacheMiss::BoundMethod)
                        } else {
                            BuiltinCallProbe::Uncacheable
                        }
                    }
                }
            }
            _ => BuiltinCallProbe::Uncacheable,
        }
    }

    /// Overwrite this call site's entry with a class entry (cold paths only).
    #[inline]
    fn store_call_builtin_cache_entry(
        code: &crate::bytecode::FnCode,
        call_site: usize,
        entry: CallBuiltinCacheEntry,
    ) {
        code.call_builtin_cache.borrow_mut().set_or_init(
            &code.insns,
            call_site,
            crate::bytecode::is_call_builtin_cache_site,
            || CallBuiltinCacheEntry::Empty,
            entry,
        );
    }

    /// Consume one execution-free probe token, populating a cacheable miss
    /// without reading the call-site cache a second time.
    fn call_with_builtin_site_cache(
        &mut self,
        code: &crate::bytecode::FnCode,
        call_site: usize,
        function: Value,
        arguments: &[ExpandedCallArg],
        probe: BuiltinCallProbe,
    ) -> Result<Value> {
        match probe {
            BuiltinCallProbe::Uncacheable => self.call_function_expanded(function, arguments),
            BuiltinCallProbe::Vector(_) => {
                unreachable!("vector tokens are consumed by the opcode loop")
            }
            BuiltinCallProbe::Expanded(dispatch) => {
                if self.vm_hooks_flags & VM_HOOK_PROFILE != 0 {
                    self.call_function_expanded(function, arguments)
                } else {
                    dispatch(self, arguments)
                }
            }
            BuiltinCallProbe::BoundMethod(handle) => {
                if self.vm_hooks_flags & VM_HOOK_PROFILE != 0 {
                    self.call_function_expanded(function, arguments)
                } else {
                    self.call_direct_bound_method_expanded(handle, function, arguments)
                }
            }
            BuiltinCallProbe::ClassAfterPrimitiveMiss => {
                let ValueKind::PyClass(class) = function.kind() else {
                    unreachable!("a negative class token must retain its class callee")
                };
                self.call_class_after_primitive_miss(std::rc::Rc::clone(class), arguments)
            }
            BuiltinCallProbe::PlainClass(plan) => {
                let ValueKind::PyClass(class) = function.kind() else {
                    unreachable!("a plain-class token must retain its class callee")
                };
                if plan.is_current(class) {
                    return self.construct_plain_class(class, &plan, arguments);
                }
                // Some class was mutated since the plan was resolved.
                let Some(fresh) = self.resolve_plain_class_plan(class) else {
                    // No longer plain (metaclass `__call__`, `__new__`,
                    // abstract methods, a descriptor `__init__`, ...): demote
                    // the site to the generic construction tail.
                    let class = Rc::clone(class);
                    Self::store_call_builtin_cache_entry(
                        code,
                        call_site,
                        CallBuiltinCacheEntry::ClassAfterPrimitiveMiss(Rc::downgrade(&class)),
                    );
                    return self.call_class_after_primitive_miss(class, arguments);
                };
                if plan.refresh_from(&fresh) {
                    // An unrelated mutation: same facts under a new stamp.
                    return self.construct_plain_class(class, &plan, arguments);
                }
                let fresh = Rc::new(fresh);
                Self::store_call_builtin_cache_entry(
                    code,
                    call_site,
                    CallBuiltinCacheEntry::PlainClass(Rc::clone(&fresh)),
                );
                self.construct_plain_class(class, &fresh, arguments)
            }
            BuiltinCallProbe::EligibleMiss(BuiltinCallCacheMiss::Registry) => {
                let ValueKind::BuiltinFunction(name) = function.kind() else {
                    unreachable!("a registry miss token must retain its registry callee")
                };
                let Some(registration) = crate::builtin_registry::lookup_registration(name) else {
                    return self.call_function_expanded(function, arguments);
                };
                let fast = registration
                    .fast
                    .map(|fast| (fast, registration.min_arity, registration.max_arity));
                code.call_builtin_cache.borrow_mut().set_or_init(
                    &code.insns,
                    call_site,
                    crate::bytecode::is_call_builtin_cache_site,
                    || CallBuiltinCacheEntry::Empty,
                    CallBuiltinCacheEntry::Cached(Box::new(
                        super::formatting::CallBuiltinCachedEntry {
                            key: super::formatting::CallBuiltinCacheKey::RegistryName(name),
                            dispatch: registration.dispatch,
                            fast,
                        },
                    )),
                );
                if self.vm_hooks_flags & VM_HOOK_PROFILE != 0 {
                    self.call_builtin_function_value(&function, arguments)
                } else {
                    (registration.dispatch)(self, arguments)
                }
            }
            BuiltinCallProbe::EligibleMiss(
                miss @ (BuiltinCallCacheMiss::Class | BuiltinCallCacheMiss::FirstClass),
            ) => {
                let ValueKind::PyClass(class) = function.kind() else {
                    unreachable!("a class miss token must retain its class callee")
                };
                let class = std::rc::Rc::clone(class);

                // This is the sole primitive-map probe on a cold class miss.
                let Some(dispatch) = super::primitive_class_dispatch(&class) else {
                    // Only the first class seen at a site may install a
                    // construction plan; see `BuiltinCallCacheMiss::Class`.
                    if matches!(miss, BuiltinCallCacheMiss::FirstClass)
                        && let Some(plan) = self.resolve_plain_class_plan(&class)
                    {
                        let plan = Rc::new(plan);
                        Self::store_call_builtin_cache_entry(
                            code,
                            call_site,
                            CallBuiltinCacheEntry::PlainClass(Rc::clone(&plan)),
                        );
                        return self.construct_plain_class(&class, &plan, arguments);
                    }
                    Self::store_call_builtin_cache_entry(
                        code,
                        call_site,
                        CallBuiltinCacheEntry::ClassAfterPrimitiveMiss(std::rc::Rc::downgrade(
                            &class,
                        )),
                    );
                    return self.call_class_after_primitive_miss(class, arguments);
                };

                // Positive dispatch is safe during an internal class borrow
                // conflict, but metadata observed under that conflict must not
                // be retained.
                let (canonical_tag, builtin_type_tag) =
                    match super::try_primitive_class_tags(&class) {
                        Ok(tags) => tags,
                        Err(_) => return dispatch(self, arguments),
                    };
                // Resolve canonical primitive classes (`str`, `int`, `float`,
                // `bool`, `list`, `tuple`, ...), the six `BuiltinTypeClass`
                // singletons, and untagged `range` to their registry vectorcall
                // entry when its dispatch matches `PRIMITIVE_CLASS_DISPATCH`.
                let registration_name = canonical_tag
                    .filter(|tag| tag.is_primitive())
                    .map(|tag| tag.canonical_name())
                    .or_else(|| {
                        builtin_type_tag
                            .map(|tag| super::BuiltinTypeClass::from_tag(tag).class_name())
                    })
                    .or_else(|| {
                        std::rc::Rc::ptr_eq(&class, &crate::interpreter::range_class_singleton())
                            .then_some("range")
                    });
                let fast = registration_name.and_then(|name| {
                    crate::builtin_registry::lookup_registration(name).and_then(|registration| {
                        std::ptr::fn_addr_eq(registration.dispatch, dispatch)
                            .then_some(registration.fast)
                            .flatten()
                            .map(|fast| (fast, registration.min_arity, registration.max_arity))
                    })
                });
                code.call_builtin_cache.borrow_mut().set_or_init(
                    &code.insns,
                    call_site,
                    crate::bytecode::is_call_builtin_cache_site,
                    || CallBuiltinCacheEntry::Empty,
                    CallBuiltinCacheEntry::Cached(Box::new(
                        super::formatting::CallBuiltinCachedEntry {
                            key: super::formatting::CallBuiltinCacheKey::PrimitiveClass(
                                std::rc::Rc::downgrade(&class),
                            ),
                            dispatch,
                            fast,
                        },
                    )),
                );
                dispatch(self, arguments)
            }
            BuiltinCallProbe::EligibleMiss(BuiltinCallCacheMiss::BoundMethod) => {
                if let Some(handle) = crate::interpreter::DirectBoundMethod::resolve(&function) {
                    if let ValueKind::BuiltinObject { state, .. } = function.kind() {
                        let state_ptr = std::rc::Rc::downgrade(state);
                        if let Some(slot) = code.call_builtin_cache.borrow_mut().get_mut_or_init(
                            &code.insns,
                            call_site,
                            crate::bytecode::is_call_builtin_cache_site,
                            || CallBuiltinCacheEntry::Empty,
                        ) {
                            if let CallBuiltinCacheEntry::BoundMethod(existing) = slot {
                                existing.state_ptr = state_ptr;
                                existing.handle = handle;
                            } else {
                                *slot = CallBuiltinCacheEntry::BoundMethod(Box::new(
                                    super::formatting::CallBoundMethodCacheEntry {
                                        state_ptr,
                                        handle,
                                    },
                                ));
                            }
                        }
                    }
                    if self.vm_hooks_flags & VM_HOOK_PROFILE != 0 {
                        return self.call_function_expanded(function, arguments);
                    }
                    return self.call_direct_bound_method_expanded(handle, function, arguments);
                }
                self.call_function_expanded(function, arguments)
            }
        }
    }

    /// Warm per-site hit on a bound built-in method at `Insn::Call` (#3678).
    /// Keeps hot 0/1/2-arg non-reentrant calls single-borrow and allocation-free,
    /// out of line from the main VM loop body.
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn exec_bound_builtin_method_hit(
        &mut self,
        regs: &RegSlice,
        num_locals: crate::bytecode::Reg,
        func_reg: crate::bytecode::Reg,
        argc: u8,
        handle: crate::interpreter::DirectBoundMethod,
        code: &crate::bytecode::FnCode,
        call_site_pc: usize,
    ) -> Result<Value> {
        let args_base = (func_reg + 1) as usize;
        let args_end = args_base + argc as usize;
        let function = &regs[func_reg as usize];
        if let Some(result) = Self::try_call_direct_bound_method_fast(
            handle,
            function,
            &(**regs)[args_base..args_end],
        )? {
            return Ok(result);
        }
        let args = Self::read_call_method_args(regs, func_reg + 1, argc, num_locals)?;
        self.exec_bound_builtin_method_slow(regs, function, args, handle, code, call_site_pc)
    }

    #[cold]
    #[inline(never)]
    fn exec_bound_builtin_method_slow(
        &mut self,
        regs: &RegSlice,
        function: &Value,
        args: smallvec::SmallVec<[Value; 4]>,
        handle: crate::interpreter::DirectBoundMethod,
        code: &crate::bytecode::FnCode,
        call_site_pc: usize,
    ) -> Result<Value> {
        let cur_line = code.line_at(call_site_pc);
        if cur_line != 0 {
            self.cold
                .call_site_lines
                .push((regs.non_null_ptr().as_ptr(), cur_line));
        }
        let result = self.call_direct_bound_method_slow(handle, function, args);
        if cur_line != 0 {
            self.cold.call_site_lines.pop();
        }
        result
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn call_positional_cached(
        &mut self,
        registers: &mut RegSlice,
        number_of_locals: crate::bytecode::Reg,
        function_register: crate::bytecode::Reg,
        argument_count: u8,
        function: Value,
        code: &crate::bytecode::FnCode,
        call_site: usize,
        probe: PositionalCallCacheProbe,
    ) -> Result<Value> {
        // `C()` on a plain class whose `__init__` is `object.__init__` only
        // allocates: no Python code runs, so the argument buffer and the
        // caller-line bookkeeping below are skipped entirely (issue #3383).
        if argument_count == 0
            && let PositionalCallCacheProbe::Probed(BuiltinCallProbe::PlainClass(plan)) = &probe
            && plan.is_allocation_only()
            && let ValueKind::PyClass(class) = function.kind()
            && plan.is_current(class)
        {
            return self.construct_plain_class(class, plan, &[]);
        }

        let argument_base = (function_register + 1) as usize;
        let argument_end = argument_base + argument_count as usize;
        let lend_by_move = should_lend_builtin_call_arguments(
            &function,
            &(**registers)[argument_base..argument_end],
        );

        // Validate before moving anything so an error cannot leave temporary
        // registers unset.
        if lend_by_move {
            for offset in 0..crate::bytecode::Reg::from(argument_count) {
                let register = function_register + 1 + offset;
                if registers[register as usize].is_unset() {
                    vm_read(registers, register, number_of_locals)?;
                }
            }
        }

        let mut buffer = std::mem::take(&mut self.call_arg_buf);
        buffer.clear();
        let fill_result = if lend_by_move {
            for offset in 0..crate::bytecode::Reg::from(argument_count) {
                let register = function_register + 1 + offset;
                let value = std::mem::replace(
                    &mut registers[register as usize],
                    pyrust_core::Value::unset(),
                );
                buffer.push(ExpandedCallArg { name: None, value });
            }
            Ok(())
        } else {
            (|| {
                for offset in 0..crate::bytecode::Reg::from(argument_count) {
                    buffer.push(ExpandedCallArg {
                        name: None,
                        value: vm_read(
                            registers,
                            function_register + 1 + offset,
                            number_of_locals,
                        )?,
                    });
                }
                Ok(())
            })()
        };
        if let Err(error) = fill_result {
            buffer.clear();
            self.call_arg_buf = buffer;
            return Err(error);
        }

        let probe = match probe {
            PositionalCallCacheProbe::Probed(probe) => probe,
            PositionalCallCacheProbe::Unprobed => {
                Self::probe_builtin_call_cache(code, call_site, &function, None)
            }
        };
        Self::publish_frame_line_for_builtin(&function, code, call_site);
        let current_line = if !matches!(function.kind(), ValueKind::BuiltinFunction(_)) {
            code.line_at(call_site)
        } else {
            0
        };
        let pushed_line = current_line != 0;
        if pushed_line {
            self.cold
                .call_site_lines
                .push((registers.non_null_ptr().as_ptr(), current_line));
        }
        let result = self.call_with_builtin_site_cache(code, call_site, function, &buffer, probe);
        if pushed_line {
            self.cold.call_site_lines.pop();
        }

        if lend_by_move {
            for (offset, argument) in buffer.drain(..).enumerate() {
                registers[(function_register + 1 + offset as crate::bytecode::Reg) as usize] =
                    argument.value;
            }
        } else {
            buffer.clear();
        }
        self.call_arg_buf = buffer;
        result
    }

    /// The plain-class plan an `Insn::CallKw` site cached for the class
    /// `function` (issue #3592), without validating its stamp or touching
    /// the cache otherwise: the keyword constructor trampoline's probe.
    #[inline]
    pub(super) fn probe_keyword_class_plan(
        code: &crate::bytecode::FnCode,
        call_site: usize,
        function: &Value,
    ) -> Option<Rc<super::calls::PlainClassPlan>> {
        match Self::probe_builtin_call_cache(code, call_site, function, None) {
            BuiltinCallProbe::PlainClass(plan) => Some(plan),
            _ => None,
        }
    }

    /// The current plain-class plan of the `Insn::CallKw` site `call_site`
    /// constructing `class` (the callee `function`), maintained exactly as
    /// a positional `Insn::Call` site maintains its own (issue #3592): the
    /// first class seen installs its plan, a stale plan is refreshed in
    /// place or replaced, and a class that is (or stops being) plain marks
    /// the site with a negative class entry.  `None` sends the construction
    /// down the generic class-call path.
    pub(super) fn keyword_class_site_plan(
        &mut self,
        code: &crate::bytecode::FnCode,
        call_site: usize,
        function: &Value,
        class: &Rc<std::cell::RefCell<pyrust_core::PyClass>>,
    ) -> Option<Rc<super::calls::PlainClassPlan>> {
        let demote = |class: &Rc<std::cell::RefCell<pyrust_core::PyClass>>| {
            Self::store_call_builtin_cache_entry(
                code,
                call_site,
                CallBuiltinCacheEntry::ClassAfterPrimitiveMiss(Rc::downgrade(class)),
            );
        };
        match Self::probe_builtin_call_cache(code, call_site, function, None) {
            BuiltinCallProbe::PlainClass(plan) => {
                if plan.is_current(class) {
                    return Some(plan);
                }
                let Some(fresh) = self.resolve_plain_class_plan(class) else {
                    demote(class);
                    return None;
                };
                if plan.refresh_from(&fresh) {
                    return Some(plan);
                }
                let fresh = Rc::new(fresh);
                Self::store_call_builtin_cache_entry(
                    code,
                    call_site,
                    CallBuiltinCacheEntry::PlainClass(Rc::clone(&fresh)),
                );
                Some(fresh)
            }
            BuiltinCallProbe::EligibleMiss(BuiltinCallCacheMiss::FirstClass) => {
                // A primitive class (`dict(a=1)`) is constructed by its own
                // dispatcher on the generic path.
                if super::primitive_class_dispatch(class).is_none()
                    && let Some(plan) = self.resolve_plain_class_plan(class)
                {
                    let plan = Rc::new(plan);
                    Self::store_call_builtin_cache_entry(
                        code,
                        call_site,
                        CallBuiltinCacheEntry::PlainClass(Rc::clone(&plan)),
                    );
                    return Some(plan);
                }
                demote(class);
                None
            }
            // A negative entry for this class, or a polymorphic site.
            _ => None,
        }
    }
}

#[inline]
fn should_lend_builtin_call_arguments(function: &Value, arguments: &[Value]) -> bool {
    matches!(function.kind(), ValueKind::BuiltinFunction(_))
        && arguments.iter().any(Value::is_heap_tuple)
}
