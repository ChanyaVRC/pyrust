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
    /// The callee is a bound method of a native-class instance matching
    /// this site's cached guarded route (issue #4024). The plain `Call` loop
    /// hands it to `call_positional_cached`, so the frame-line and caller-line
    /// bookkeeping is the generic call's own; the consumer re-validates the
    /// route's receiver class and class stamp before dispatching.
    BoundNativeMethod(Rc<crate::interpreter::DirectBoundNativeRoute>),
    ClassAfterPrimitiveMiss,
    /// The callee is the plain class this site cached a construction plan
    /// for. The consumer validates the plan's stamp immediately before use.
    PlainClass(Rc<super::calls::PlainClassPlan>),
    EligibleMiss(BuiltinCallCacheMiss),
}

/// Outcome of the single-borrow `ValueKind::BuiltinObject` bound-method fast
/// lane at `Insn::Call` / `CallSpecialForWith` (#4141).
pub(super) enum BoundObjectCallOutcome {
    /// Executed directly (`BoundMethod` or `BoundNativeMethod`); store value in `regs[func_reg]`.
    Done(Value),
    /// Cache matched a bound plain-generator `.send` with `argc == 1` and frame
    /// hooks clear; caller enters `vm_try_enter_bound_send_drive`.
    GenSend,
    /// Cache miss, stale native route, or non-bound `BuiltinObject`; caller
    /// falls through to `probe_builtin_vectorcall` / `call_positional_cached`.
    Miss,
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
        if self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS != 0 {
            return Ok(MemoCallProbe::Bypass);
        }
        let (user_fn, function_id, positional_parameter_count) = match function.kind() {
            ValueKind::UserFunction(function) if function.is_memo_pure.get() => (
                function,
                function.id,
                function.memo_positional_parameter_count,
            ),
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
            // Once memoization is permanently disabled for this function, clear
            // `is_memo_pure` so subsequent `CallMemo` sites bypass
            // `probe_memoized_call` and `memo_stats` HashMap lookups (#4221).
            user_fn.is_memo_pure.set(false);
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
                    let fn_id = key.0;
                    self.finish_memoized_call(key, &result);
                    if matches!(self.cold.memo_stats.get(&fn_id), Some((_, _, false)))
                        && let ValueKind::UserFunction(user_fn) = function.kind()
                    {
                        user_fn.is_memo_pure.set(false);
                    }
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
            ValueKind::BuiltinObject { ops, state } => {
                let cache = code.call_builtin_cache.borrow();
                match cache.get(call_site) {
                    Some(CallBuiltinCacheEntry::BoundMethod(entry))
                        if entry.state_ptr.as_ptr() == std::rc::Rc::as_ptr(state)
                            || entry.handle.matches_bound_method_ops_state(
                                ops,
                                state,
                                entry.native.as_deref(),
                            ) =>
                    {
                        match &entry.native {
                            None => BuiltinCallProbe::BoundMethod(entry.handle),
                            Some(route) => BuiltinCallProbe::BoundNativeMethod(Rc::clone(route)),
                        }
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
            BuiltinCallProbe::BoundNativeMethod(route) => {
                self.call_cached_bound_native_method(code, call_site, &route, function, arguments)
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
                // singletons, untagged `range`, and exact `type` (1-arg
                // `type(x)` vectorcall, issue #3821) to their fast entry when
                // their dispatch matches `PRIMITIVE_CLASS_DISPATCH`.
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
                let fast = registration_name
                    .and_then(|name| {
                        crate::builtin_registry::lookup_registration(name).and_then(
                            |registration| {
                                std::ptr::fn_addr_eq(registration.dispatch, dispatch)
                                    .then_some(registration.fast)
                                    .flatten()
                                    .map(|fast| {
                                        (fast, registration.min_arity, registration.max_arity)
                                    })
                            },
                        )
                    })
                    .or_else(|| {
                        (std::rc::Rc::ptr_eq(&class, &crate::interpreter::type_class_singleton())
                            && crate::builtin_registry::lookup("type").is_some_and(
                                |reg_dispatch| std::ptr::fn_addr_eq(reg_dispatch, dispatch),
                            ))
                        .then_some((
                            type_one_arg_vectorcall as BuiltinVectorcallDispatch,
                            1,
                            1,
                        ))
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
                if let Some((handle, native)) =
                    crate::interpreter::DirectBoundMethod::resolve(&function)
                {
                    Self::store_bound_method_site(
                        code,
                        call_site,
                        &function,
                        handle,
                        native.clone(),
                    );
                    if self.vm_hooks_flags & VM_HOOK_PROFILE != 0 {
                        return self.call_function_expanded(function, arguments);
                    }
                    if let Some(route) = native {
                        return self.call_cached_bound_native_method(
                            code, call_site, &route, function, arguments,
                        );
                    }
                    return self.call_direct_bound_method_expanded(handle, function, arguments);
                }
                self.call_function_expanded(function, arguments)
            }
        }
    }

    /// Record `handle` (with the guarded route of a `Native` handle) as this
    /// site's bound built-in method entry, keyed by the weak identity of
    /// `function`'s `BoundMethodState` (issues #3678, #4024).
    fn store_bound_method_site(
        code: &crate::bytecode::FnCode,
        call_site: usize,
        function: &Value,
        handle: crate::interpreter::DirectBoundMethod,
        native: Option<Rc<crate::interpreter::DirectBoundNativeRoute>>,
    ) {
        let ValueKind::BuiltinObject { state, .. } = function.kind() else {
            return;
        };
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
                existing.native = native;
            } else {
                *slot = CallBuiltinCacheEntry::BoundMethod(Box::new(
                    super::formatting::CallBoundMethodCacheEntry {
                        state_ptr,
                        handle,
                        native,
                    },
                ));
            }
        }
    }

    /// Call a bound native-class method (`m = sio.readline; m()`) through the
    /// guarded route its probe token carried (#4024). The token already
    /// holds the route, so the call-site cache is not read again; only a
    /// route whose receiver class or class lookup changed re-resolves, and
    /// the fresh decision is stored for the next call.
    fn call_cached_bound_native_method(
        &mut self,
        code: &crate::bytecode::FnCode,
        call_site: usize,
        route: &crate::interpreter::DirectBoundNativeRoute,
        function: Value,
        arguments: &[ExpandedCallArg],
    ) -> Result<Value> {
        // Armed `setprofile` (like settrace / monitoring) takes the generic
        // call inside `call_direct_bound_native_method`.
        match self.call_direct_bound_native_method(route, &function, arguments) {
            Some(result) => result,
            None => self
                .call_bound_native_method_after_stale_route(code, call_site, function, arguments),
        }
    }

    /// Re-resolve a site whose native route no longer matches its receiver
    /// (`__class__` reassignment, a changed class lookup), store the fresh
    /// decision, and complete this call through it.
    #[cold]
    #[inline(never)]
    fn call_bound_native_method_after_stale_route(
        &mut self,
        code: &crate::bytecode::FnCode,
        call_site: usize,
        function: Value,
        arguments: &[ExpandedCallArg],
    ) -> Result<Value> {
        if let Some((handle, native)) = crate::interpreter::DirectBoundMethod::resolve(&function) {
            Self::store_bound_method_site(code, call_site, &function, handle, native.clone());
            if let Some(route) = native
                && let Some(result) =
                    self.call_direct_bound_native_method(&route, &function, arguments)
            {
                return result;
            }
        }
        self.call_function_expanded(function, arguments)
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
        // allocates, a planned base-layout or `StopIteration`-layout exception
        // only packs its positional arguments into native slots, and a planned
        // native constructor with a register-window fast path (`date`,
        // `datetime`, `timedelta`, `BytesIO`, `StringIO`, `deque`) constructs
        // directly from the caller's register slice without `ExpandedCallArg`
        // staging (issues #3383, #3918, #4153).
        if let PositionalCallCacheProbe::Probed(BuiltinCallProbe::PlainClass(plan)) = &probe
            && plan.has_reg_window_fast_path()
            && let ValueKind::PyClass(class) = function.kind()
            && plan.is_current(class)
        {
            if plan.is_allocation_only() {
                if plan.is_exception_layout() {
                    return self.construct_planned_exception_from_regs(
                        registers,
                        number_of_locals,
                        function_register,
                        argument_count,
                        class,
                        plan,
                    );
                }
                if argument_count == 0 {
                    return Ok(self.allocate_plain_instance(class, plan));
                }
            } else if let Some(value) = self.construct_planned_native_from_regs(
                registers,
                number_of_locals,
                function_register,
                argument_count,
                class,
                plan,
            )? {
                return Ok(value);
            }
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

    /// Single-borrow warm hit dispatcher for `ValueKind::BuiltinObject` bound
    /// methods at `Insn::Call` and `CallSpecialForWith` (#4141).
    ///
    /// Keeps `run_bytecode_inner_impl` frame size unchanged (`#[inline(never)]`)
    /// while eliminating redundant `function.kind()` decodes, `BoundMethodOps`
    /// `TypeId` checks, `Rc::clone(route)`, `Value::clone(function)`, and
    /// `call_arg_buf`/`invoke_arg_buf` churn on warm bound-method hits.
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn try_exec_bound_object_call(
        &mut self,
        regs: &RegSlice,
        num_locals: crate::bytecode::Reg,
        func_reg: crate::bytecode::Reg,
        argc: u8,
        state_ptr: *const std::cell::RefCell<Box<dyn std::any::Any>>,
        code: &crate::bytecode::FnCode,
        call_site_pc: usize,
    ) -> Result<BoundObjectCallOutcome> {
        // SAFETY: `regs[func_reg]` holds the live `Rc<BuiltinState>` for
        // `state_ptr` and is immutable for the duration of this borrow. All
        // borrows of `state_ref` end before any `&mut self` call that may run
        // Python code.
        let state_ref = unsafe { &*state_ptr };
        // Single `code.call_builtin_cache.borrow()` probe returning a `Copy`
        // (zero-`Drop`) hit enum (#4162, #4200): typed bound builtin methods
        // (`list.append`, `dict.get`, `set.add`, `deque.*`, `__len__`, `str.*`)
        // stay zero-`Drop` and compact inline, while bound native-class methods
        // (`sio.readline`, `bio.readline`, `pat.search`, `m.span`) validate
        // once with zero `receiver` clone and zero second cache borrow.
        #[derive(Clone, Copy)]
        enum BoundCacheHit {
            Direct(crate::interpreter::DirectBoundMethod),
            Native {
                registration: &'static crate::builtin_registry::BuiltinReg,
                fast_method: Option<crate::interpreter::builtin_methods::DirectNativeMethodFastFn>,
                publishes_vm_line: bool,
            },
            GenSend,
            GenericFallback,
            Miss,
        }
        let hit = {
            let cache = code.call_builtin_cache.borrow();
            match cache.get(call_site_pc) {
                Some(CallBuiltinCacheEntry::BoundMethod(entry))
                    if entry.state_ptr.as_ptr() == state_ptr
                        || entry.handle.matches_bound_method_value(
                            &regs[func_reg as usize],
                            entry.native.as_deref(),
                        ) =>
                {
                    match &entry.native {
                        None => {
                            if !entry.handle.is_gen_send() {
                                BoundCacheHit::Direct(entry.handle)
                            } else if argc == 1 {
                                BoundCacheHit::GenSend
                            } else {
                                BoundCacheHit::GenericFallback
                            }
                        }
                        Some(route) => {
                            // SAFETY: `entry.state_ptr == state_ptr` or
                            // `matches_bound_method_value` proved `state_ref`
                            // holds `BoundMethodState`.
                            match unsafe { route.validate_no_clone_from_verified_state(state_ref) }
                            {
                                Some(Some((registration, fast_method, publishes_vm_line))) => {
                                    BoundCacheHit::Native {
                                        registration,
                                        fast_method,
                                        publishes_vm_line,
                                    }
                                }
                                Some(None) => BoundCacheHit::GenericFallback,
                                None => BoundCacheHit::Miss,
                            }
                        }
                    }
                }
                _ => BoundCacheHit::Miss,
            }
        };
        match hit {
            BoundCacheHit::Direct(handle) => {
                // SAFETY: `entry.state_ptr == state_ptr` (live `Weak` installed
                // after `DirectBoundMethod::resolve`) or `matches_bound_method_value`
                // (`is_bound_method_ops(ops)`) proved `state_ref` holds
                // `BoundMethodState`.
                let fast_res = match argc {
                    1 => {
                        let a0 = &regs[(func_reg + 1) as usize];
                        if a0.is_unset() {
                            None
                        } else {
                            let val = unsafe {
                                Self::try_call_direct_bound_method_fast_1arg_state_verified(
                                    handle, state_ref, a0,
                                )
                            }?;
                            (!val.is_unset()).then_some(val)
                        }
                    }
                    0 => unsafe {
                        Self::try_call_direct_bound_method_fast_0arg_state_verified(
                            handle, state_ref,
                        )
                    }?,
                    _ => {
                        let args_base = (func_reg + 1) as usize;
                        let args_end = args_base + usize::from(argc);
                        unsafe {
                            Self::try_call_direct_bound_method_fast_state_verified(
                                handle,
                                state_ref,
                                &(**regs)[args_base..args_end],
                            )
                        }?
                    }
                };
                if let Some(result) = fast_res {
                    return Ok(BoundObjectCallOutcome::Done(result));
                }
                self.exec_bound_builtin_method_slow_from_regs(
                    regs,
                    num_locals,
                    func_reg,
                    argc,
                    handle,
                    code,
                    call_site_pc,
                )
            }
            BoundCacheHit::Native {
                registration,
                fast_method,
                publishes_vm_line,
            } => self.exec_bound_native_validated_hit(
                regs,
                num_locals,
                func_reg,
                argc,
                state_ptr,
                registration,
                fast_method,
                publishes_vm_line,
                code,
                call_site_pc,
            ),
            BoundCacheHit::GenSend => Ok(BoundObjectCallOutcome::GenSend),
            BoundCacheHit::GenericFallback => {
                let result = self.exec_bound_object_generic_fallback(
                    regs,
                    num_locals,
                    func_reg,
                    argc,
                    code,
                    call_site_pc,
                )?;
                Ok(BoundObjectCallOutcome::Done(result))
            }
            BoundCacheHit::Miss => Ok(BoundObjectCallOutcome::Miss),
        }
    }

    #[cold]
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn exec_bound_builtin_method_slow_from_regs(
        &mut self,
        regs: &RegSlice,
        num_locals: crate::bytecode::Reg,
        func_reg: crate::bytecode::Reg,
        argc: u8,
        handle: crate::interpreter::DirectBoundMethod,
        code: &crate::bytecode::FnCode,
        call_site_pc: usize,
    ) -> Result<BoundObjectCallOutcome> {
        let function = &regs[func_reg as usize];
        let args = Self::read_call_method_args(regs, func_reg + 1, argc, num_locals)?;
        let result =
            self.exec_bound_builtin_method_slow(regs, function, args, handle, code, call_site_pc)?;
        Ok(BoundObjectCallOutcome::Done(result))
    }

    /// Out-of-line direct dispatch for a validated bound native-class method
    /// (`rl = sio.readline; rl()`, `sp = m.span; sp()`, `ap = arr.append; ap(x)`,
    /// #4141, #4200).
    ///
    /// When a register-window `fast_method` is installed and `!publishes_vm_line`,
    /// invokes `fast_fn(self, &bound.receiver, args_slice)` directly under a
    /// shared `BoundMethodState` borrow with zero `receiver` clone and zero
    /// `call_site_lines` push/pop. Otherwise clones `receiver` once, drops the
    /// state borrow, and dispatches through `reg.fast`, stack-staged 0-arg
    /// `[ExpandedCallArg; 1]`, or `exec_bound_native_method_with_args`.
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn exec_bound_native_validated_hit(
        &mut self,
        regs: &RegSlice,
        num_locals: crate::bytecode::Reg,
        func_reg: crate::bytecode::Reg,
        argc: u8,
        state_ptr: *const std::cell::RefCell<Box<dyn std::any::Any>>,
        reg: &'static crate::builtin_registry::BuiltinReg,
        fast_method: Option<crate::interpreter::builtin_methods::DirectNativeMethodFastFn>,
        publishes_vm_line: bool,
        code: &crate::bytecode::FnCode,
        call_site_pc: usize,
    ) -> Result<BoundObjectCallOutcome> {
        // SAFETY: Caller verified `state_ptr` points to live `BoundMethodState`
        // kept alive by `regs[func_reg]`.
        let state_ref = unsafe { &*state_ptr };
        if let Some(fast_fn) = fast_method
            && !publishes_vm_line
        {
            let args_slice = if argc == 0 {
                &[]
            } else {
                let base = (func_reg + 1) as usize;
                &(**regs)[base..base + usize::from(argc)]
            };
            if !args_slice.iter().any(Value::is_unset) {
                // SAFETY: `state_ref` holds `BoundMethodState`; `fast_fn` obeys
                // the non-reentrant register-window contract (no Python
                // callbacks while the shared `state_ref` borrow is held).
                if let Some(result) = unsafe {
                    self.call_bound_native_fast_state_verified(fast_fn, state_ref, args_slice)
                }? {
                    return Ok(BoundObjectCallOutcome::Done(result));
                }
            }
        }
        // SAFETY: `state_ref` holds `BoundMethodState`. Release the borrow
        // before running generic native dispatch that may re-enter Python.
        let receiver = unsafe { Self::clone_bound_receiver_state_verified(state_ref) };
        if let Some(fast) = reg.fast {
            return self.exec_bound_native_fast_from_regs(
                regs,
                num_locals,
                func_reg,
                argc,
                fast,
                reg.min_arity,
                reg.max_arity,
                receiver,
                publishes_vm_line,
                code,
                call_site_pc,
            );
        }
        if argc == 0 {
            let stack_args = [ExpandedCallArg {
                name: None,
                value: receiver,
            }];
            let cur_line = code.line_at(call_site_pc);
            if publishes_vm_line {
                pyrust_core::set_current_vm_line(cur_line);
                pyrust_core::set_current_vm_pc(call_site_pc as u32);
            }
            if cur_line != 0 {
                self.cold
                    .call_site_lines
                    .push((regs.non_null_ptr().as_ptr(), cur_line));
            }
            let result = (reg.dispatch)(self, &stack_args);
            if cur_line != 0 {
                self.cold.call_site_lines.pop();
            }
            return Ok(BoundObjectCallOutcome::Done(result?));
        }
        self.exec_bound_native_method_with_args(
            regs,
            num_locals,
            func_reg,
            argc,
            reg.dispatch,
            receiver,
            publishes_vm_line,
            code,
            call_site_pc,
        )
    }

    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn exec_bound_native_method_with_args(
        &mut self,
        regs: &RegSlice,
        num_locals: crate::bytecode::Reg,
        func_reg: crate::bytecode::Reg,
        argc: u8,
        dispatch: crate::builtin_registry::BuiltinDispatchFn,
        receiver: Value,
        publishes_vm_line: bool,
        code: &crate::bytecode::FnCode,
        call_site_pc: usize,
    ) -> Result<BoundObjectCallOutcome> {
        if argc > 3 {
            let result = self.exec_bound_native_method_many(
                regs,
                num_locals,
                func_reg,
                argc,
                dispatch,
                receiver,
                publishes_vm_line,
                code,
                call_site_pc,
            )?;
            return Ok(BoundObjectCallOutcome::Done(result));
        }
        let argc_usize = usize::from(argc);
        let mut stack_args = [
            ExpandedCallArg {
                name: None,
                value: receiver,
            },
            ExpandedCallArg {
                name: None,
                value: Value::unset(),
            },
            ExpandedCallArg {
                name: None,
                value: Value::unset(),
            },
            ExpandedCallArg {
                name: None,
                value: Value::unset(),
            },
        ];
        for i in 0..argc_usize {
            stack_args[1 + i].value =
                vm_read(regs, func_reg + 1 + i as crate::bytecode::Reg, num_locals)?;
        }
        let cur_line = code.line_at(call_site_pc);
        if publishes_vm_line {
            pyrust_core::set_current_vm_line(cur_line);
            pyrust_core::set_current_vm_pc(call_site_pc as u32);
        }
        if cur_line != 0 {
            self.cold
                .call_site_lines
                .push((regs.non_null_ptr().as_ptr(), cur_line));
        }
        let result = dispatch(self, &stack_args[..1 + argc_usize]);
        if cur_line != 0 {
            self.cold.call_site_lines.pop();
        }
        Ok(BoundObjectCallOutcome::Done(result?))
    }

    #[cold]
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn exec_bound_native_fast_from_regs(
        &mut self,
        regs: &RegSlice,
        num_locals: crate::bytecode::Reg,
        func_reg: crate::bytecode::Reg,
        argc: u8,
        fast: BuiltinVectorcallDispatch,
        min_arity: u8,
        max_arity: u8,
        receiver: Value,
        publishes_vm_line: bool,
        code: &crate::bytecode::FnCode,
        call_site_pc: usize,
    ) -> Result<BoundObjectCallOutcome> {
        let total_argc = usize::from(argc) + 1;
        if !(usize::from(min_arity)..=usize::from(max_arity)).contains(&total_argc) {
            drop(receiver);
            let result = self.exec_bound_object_generic_fallback(
                regs,
                num_locals,
                func_reg,
                argc,
                code,
                call_site_pc,
            )?;
            return Ok(BoundObjectCallOutcome::Done(result));
        }
        let mut vals: smallvec::SmallVec<[Value; 5]> =
            smallvec::SmallVec::with_capacity(total_argc);
        vals.push(receiver);
        for offset in 0..crate::bytecode::Reg::from(argc) {
            vals.push(vm_read(regs, func_reg + 1 + offset, num_locals)?);
        }
        let cur_line = code.line_at(call_site_pc);
        if publishes_vm_line {
            pyrust_core::set_current_vm_line(cur_line);
            pyrust_core::set_current_vm_pc(call_site_pc as u32);
        }
        if cur_line != 0 {
            self.cold
                .call_site_lines
                .push((regs.non_null_ptr().as_ptr(), cur_line));
        }
        let result = fast(self, &vals);
        if cur_line != 0 {
            self.cold.call_site_lines.pop();
        }
        Ok(BoundObjectCallOutcome::Done(result?))
    }

    #[cold]
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn exec_bound_native_method_many(
        &mut self,
        regs: &RegSlice,
        num_locals: crate::bytecode::Reg,
        func_reg: crate::bytecode::Reg,
        argc: u8,
        dispatch: crate::builtin_registry::BuiltinDispatchFn,
        receiver: Value,
        publishes_vm_line: bool,
        code: &crate::bytecode::FnCode,
        call_site_pc: usize,
    ) -> Result<Value> {
        let mut combined = std::mem::take(&mut self.cold.invoke_arg_buf);
        combined.clear();
        combined.push(ExpandedCallArg {
            name: None,
            value: receiver,
        });
        for offset in 0..crate::bytecode::Reg::from(argc) {
            match vm_read(regs, func_reg + 1 + offset, num_locals) {
                Ok(value) => combined.push(ExpandedCallArg { name: None, value }),
                Err(error) => {
                    combined.clear();
                    self.cold.invoke_arg_buf = combined;
                    return Err(error);
                }
            }
        }
        let cur_line = code.line_at(call_site_pc);
        if publishes_vm_line {
            pyrust_core::set_current_vm_line(cur_line);
            pyrust_core::set_current_vm_pc(call_site_pc as u32);
        }
        if cur_line != 0 {
            self.cold
                .call_site_lines
                .push((regs.non_null_ptr().as_ptr(), cur_line));
        }
        let result = dispatch(self, &combined);
        if cur_line != 0 {
            self.cold.call_site_lines.pop();
        }
        combined.clear();
        self.cold.invoke_arg_buf = combined;
        result
    }

    /// Cold generic call tail for declined native routes, `reg.fast` arity
    /// mismatches, and non-1-arg bound `generator.send` calls.
    #[cold]
    #[inline(never)]
    fn exec_bound_object_generic_fallback(
        &mut self,
        regs: &RegSlice,
        num_locals: crate::bytecode::Reg,
        func_reg: crate::bytecode::Reg,
        argc: u8,
        code: &crate::bytecode::FnCode,
        call_site_pc: usize,
    ) -> Result<Value> {
        let mut buffer = std::mem::take(&mut self.call_arg_buf);
        buffer.clear();
        for offset in 0..crate::bytecode::Reg::from(argc) {
            match vm_read(regs, func_reg + 1 + offset, num_locals) {
                Ok(value) => buffer.push(ExpandedCallArg { name: None, value }),
                Err(error) => {
                    buffer.clear();
                    self.call_arg_buf = buffer;
                    return Err(error);
                }
            }
        }
        let function = regs[func_reg as usize].clone();
        Self::publish_frame_line_for_builtin(&function, code, call_site_pc);
        let cur_line = code.line_at(call_site_pc);
        if cur_line != 0 {
            self.cold
                .call_site_lines
                .push((regs.non_null_ptr().as_ptr(), cur_line));
        }
        let result = self.call_function_expanded(function, &buffer);
        if cur_line != 0 {
            self.cold.call_site_lines.pop();
        }
        buffer.clear();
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

    /// Construct a planned base-layout or `StopIteration`-layout exception
    /// from 0..=2 arbitrary registers (`Insn::CallReg`, #4221), avoiding
    /// `PlainClassPlan::clone()`, `function.clone()`, and `ExpandedCallArg`
    /// staging while preserving left-to-right `UnboundLocalError` and GC
    /// tracking parity.
    #[inline]
    #[allow(clippy::too_many_arguments)]
    fn construct_planned_exception_call_reg(
        &mut self,
        regs: &RegSlice,
        num_locals: crate::bytecode::Reg,
        arg0: crate::bytecode::Reg,
        arg1: crate::bytecode::Reg,
        argc: u8,
        class: &Rc<std::cell::RefCell<pyrust_core::PyClass>>,
        is_stop_iter: bool,
    ) -> Result<Value> {
        let (exception, pending) = match argc {
            0 => {
                if is_stop_iter {
                    Value::py_instance_exc_stop_iter_pooled(
                        Rc::clone(class),
                        Value::empty_tuple(),
                        Value::none(),
                    )
                } else {
                    Value::py_instance_exc_base_pooled(Rc::clone(class), Value::empty_tuple(), 2)
                }
            }
            1 => {
                let a0 = &regs[arg0 as usize];
                if a0.is_unset() {
                    return vm_read(regs, arg0, num_locals);
                }
                let args_tuple = Value::tuple_from_slice(std::slice::from_ref(a0));
                if is_stop_iter {
                    Value::py_instance_exc_stop_iter_pooled(
                        Rc::clone(class),
                        args_tuple,
                        a0.clone(),
                    )
                } else {
                    Value::py_instance_exc_base_pooled(Rc::clone(class), args_tuple, 2)
                }
            }
            _ => {
                let a0 = &regs[arg0 as usize];
                if a0.is_unset() {
                    return vm_read(regs, arg0, num_locals);
                }
                let a1 = &regs[arg1 as usize];
                if a1.is_unset() {
                    return vm_read(regs, arg1, num_locals);
                }
                let args_tuple = Value::tuple_from_slice(&[a0.clone(), a1.clone()]);
                if is_stop_iter {
                    Value::py_instance_exc_stop_iter_pooled(
                        Rc::clone(class),
                        args_tuple,
                        a0.clone(),
                    )
                } else {
                    Value::py_instance_exc_base_pooled(Rc::clone(class), args_tuple, 2)
                }
            }
        };
        if pending {
            self.arm_gc_hook();
        }
        Ok(exception)
    }

    /// Unified single-borrow fast path for `CallFastCallee::PyClass` across
    /// all arities at contiguous `Insn::Call` sites (#4221).
    ///
    /// Handles planned exceptions (`StopIteration()`, `ValueError()`,
    /// `ValueError(x)`, `MyErr(x)`), allocation-only classes (`C()`), native
    /// register-window constructors (`BytesIO`, `StringIO`, `deque`, `date`),
    /// cached primitive vectorcalls (`int`, `str`, `list`, `range`, ...), and
    /// planned Python `__init__` classes (`PP(i, i)`) in one
    /// `code.call_builtin_cache.borrow()` with zero `function.clone()` and
    /// zero double `kind()` decode.
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn try_exec_py_class_call_window(
        &mut self,
        regs: &RegSlice,
        num_locals: crate::bytecode::Reg,
        func_reg: crate::bytecode::Reg,
        argc: u8,
        code: &crate::bytecode::FnCode,
        call_site_pc: usize,
    ) -> Result<PyClassCallOutcome> {
        let ValueKind::PyClass(class) = regs[func_reg as usize].kind() else {
            return Ok(PyClassCallOutcome::Miss);
        };
        enum ClassCacheHit {
            BaseExc,
            StopIterExc,
            AllocOnly(Rc<crate::interpreter::PlainClassPlan>),
            NativeRegWindow(Rc<crate::interpreter::PlainClassPlan>),
            PythonInit(Rc<crate::interpreter::PlainClassPlan>),
            PrimitiveVector(BuiltinVectorcallDispatch),
            Miss,
        }
        let hit = {
            let cache = code.call_builtin_cache.borrow();
            match cache.get(call_site_pc) {
                Some(CallBuiltinCacheEntry::PlainClass(plan))
                    if plan.is_for_class(class) && plan.is_current(class) =>
                {
                    if plan.is_allocation_only() {
                        if plan.is_exception_layout() {
                            if plan.is_base_layout_exception() {
                                ClassCacheHit::BaseExc
                            } else {
                                ClassCacheHit::StopIterExc
                            }
                        } else if argc == 0 {
                            ClassCacheHit::AllocOnly(Rc::clone(plan))
                        } else {
                            ClassCacheHit::Miss
                        }
                    } else if plan.has_reg_window_fast_path() {
                        ClassCacheHit::NativeRegWindow(Rc::clone(plan))
                    } else if plan.is_python_init() {
                        ClassCacheHit::PythonInit(Rc::clone(plan))
                    } else {
                        ClassCacheHit::Miss
                    }
                }
                Some(CallBuiltinCacheEntry::Cached(entry))
                    if matches!(
                        &entry.key,
                        super::formatting::CallBuiltinCacheKey::PrimitiveClass(cached_class)
                            if cached_class.as_ptr() == Rc::as_ptr(class)
                    ) =>
                {
                    if let Some((fast, min_a, max_a)) = entry.fast
                        && (min_a..=max_a).contains(&argc)
                    {
                        ClassCacheHit::PrimitiveVector(fast)
                    } else {
                        ClassCacheHit::Miss
                    }
                }
                _ => ClassCacheHit::Miss,
            }
        };
        match hit {
            ClassCacheHit::BaseExc | ClassCacheHit::StopIterExc => {
                let is_stop_iter = matches!(hit, ClassCacheHit::StopIterExc);
                if argc <= 2 {
                    let arg0 = func_reg + 1;
                    let arg1 = func_reg + 2;
                    return self
                        .construct_planned_exception_call_reg(
                            regs,
                            num_locals,
                            arg0,
                            arg1,
                            argc,
                            class,
                            is_stop_iter,
                        )
                        .map(PyClassCallOutcome::Done);
                }
                // `argc >= 3`: borrow plan once via `probe_builtin_call_cache` path.
                Ok(PyClassCallOutcome::Miss)
            }
            ClassCacheHit::AllocOnly(plan) => Ok(PyClassCallOutcome::Done(
                self.allocate_plain_instance(class, &plan),
            )),
            ClassCacheHit::NativeRegWindow(plan) => {
                match self.construct_planned_native_from_regs(
                    regs, num_locals, func_reg, argc, class, &plan,
                )? {
                    Some(value) => Ok(PyClassCallOutcome::Done(value)),
                    None => Ok(PyClassCallOutcome::Miss),
                }
            }
            ClassCacheHit::PythonInit(plan) => Ok(PyClassCallOutcome::PythonInit(plan)),
            ClassCacheHit::PrimitiveVector(fast) => {
                let base = (func_reg + 1) as usize;
                let args = &(**regs)[base..base + usize::from(argc)];
                if args.iter().any(Value::is_unset) {
                    return Ok(PyClassCallOutcome::Miss);
                }
                fast(self, args).map(PyClassCallOutcome::Done)
            }
            ClassCacheHit::Miss => Ok(PyClassCallOutcome::Miss),
        }
    }

    /// Unified single-borrow fast path for `PyClass` callees at fused
    /// `Insn::CallReg` sites (`argc <= 2`, #4221, #4379).
    ///
    /// Returns a 1-byte [`PyClassRegStatus`] (so `Result<PyClassRegStatus>`
    /// stays `16 B` in registers with zero `sret` slot) and writes the
    /// constructed value directly into `regs[dst]` after dropping all borrows
    /// into `regs`.
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn try_exec_py_class_call_reg(
        &mut self,
        regs: &mut RegSlice,
        ops: u64,
        func_reg: crate::bytecode::Reg,
        num_locals: crate::bytecode::Reg,
        code: &crate::bytecode::FnCode,
        call_site_pc: usize,
        out_plan: &mut Option<Rc<crate::interpreter::PlainClassPlan>>,
    ) -> Result<PyClassRegStatus> {
        let dst = (ops & 0xFFFF) as u32;
        let arg0 = ((ops >> 16) & 0xFFFF) as u32;
        let arg1 = ((ops >> 32) & 0xFFFF) as u32;
        let argc = ((ops >> 48) & 0xFF) as u8;
        let value = {
            let regs_ref: &RegSlice = &*regs;
            let Some(pyrust_core::Opaque::PyClass(class)) = regs_ref[func_reg as usize]
                .as_some()
                .and_then(Value::as_opaque)
            else {
                return Ok(PyClassRegStatus::Miss);
            };
            enum ClassCacheHit {
                BaseExc,
                StopIterExc,
                AllocOnly(Rc<crate::interpreter::PlainClassPlan>),
                NativeInit(Rc<crate::interpreter::PlainClassPlan>),
                PythonInit(Rc<crate::interpreter::PlainClassPlan>),
                PrimitiveVector(BuiltinVectorcallDispatch),
                Miss,
            }
            let hit = {
                let cache = code.call_builtin_cache.borrow();
                match cache.get(call_site_pc) {
                    Some(CallBuiltinCacheEntry::PlainClass(plan))
                        if plan.is_for_class(class) && plan.is_current(class) =>
                    {
                        if plan.is_allocation_only() {
                            if plan.is_exception_layout() {
                                if plan.is_base_layout_exception() {
                                    ClassCacheHit::BaseExc
                                } else {
                                    ClassCacheHit::StopIterExc
                                }
                            } else if argc == 0 {
                                ClassCacheHit::AllocOnly(Rc::clone(plan))
                            } else {
                                ClassCacheHit::Miss
                            }
                        } else if plan.is_python_init() {
                            ClassCacheHit::PythonInit(Rc::clone(plan))
                        } else if plan.has_reg_window_fast_path() {
                            ClassCacheHit::NativeInit(Rc::clone(plan))
                        } else {
                            ClassCacheHit::Miss
                        }
                    }
                    Some(CallBuiltinCacheEntry::Cached(entry))
                        if matches!(
                            &entry.key,
                            super::formatting::CallBuiltinCacheKey::PrimitiveClass(cached_class)
                                if cached_class.as_ptr() == Rc::as_ptr(class)
                        ) =>
                    {
                        if let Some((fast, min_a, max_a)) = entry.fast
                            && (min_a..=max_a).contains(&argc)
                        {
                            ClassCacheHit::PrimitiveVector(fast)
                        } else {
                            ClassCacheHit::Miss
                        }
                    }
                    _ => ClassCacheHit::Miss,
                }
            };
            match hit {
                ClassCacheHit::BaseExc | ClassCacheHit::StopIterExc => self
                    .construct_planned_exception_call_reg(
                        regs_ref,
                        num_locals,
                        arg0,
                        arg1,
                        argc,
                        class,
                        matches!(hit, ClassCacheHit::StopIterExc),
                    )?,
                ClassCacheHit::AllocOnly(plan) => self.allocate_plain_instance(class, &plan),
                ClassCacheHit::NativeInit(plan) => {
                    let result = match argc {
                        0 => {
                            if regs_ref.is_empty() {
                                None
                            } else {
                                self.construct_planned_native_from_regs(
                                    regs_ref, num_locals, 0, 0, class, &plan,
                                )?
                            }
                        }
                        1 => {
                            let a0 = &regs_ref[arg0 as usize];
                            if a0.is_unset() {
                                return Ok(PyClassRegStatus::Miss);
                            }
                            if arg0 >= 1 {
                                self.construct_planned_native_from_regs(
                                    regs_ref,
                                    num_locals,
                                    arg0 - 1,
                                    1,
                                    class,
                                    &plan,
                                )?
                            } else {
                                let mut win = [Value::unset(), a0.clone_inline_fast()];
                                // SAFETY: `win` stays live and unaliased across the call below.
                                let win_slice =
                                    unsafe { RegSlice::from_raw(win.as_mut_ptr(), win.len()) };
                                self.construct_planned_native_from_regs(
                                    &win_slice, 0, 0, 1, class, &plan,
                                )?
                            }
                        }
                        _ => {
                            let a0 = &regs_ref[arg0 as usize];
                            let a1 = &regs_ref[arg1 as usize];
                            if a0.is_unset() || a1.is_unset() {
                                return Ok(PyClassRegStatus::Miss);
                            }
                            if arg0 >= 1 && arg1 == arg0 + 1 {
                                self.construct_planned_native_from_regs(
                                    regs_ref,
                                    num_locals,
                                    arg0 - 1,
                                    2,
                                    class,
                                    &plan,
                                )?
                            } else {
                                let mut win = [
                                    Value::unset(),
                                    a0.clone_inline_fast(),
                                    a1.clone_inline_fast(),
                                ];
                                // SAFETY: `win` stays live and unaliased across the call below.
                                let win_slice =
                                    unsafe { RegSlice::from_raw(win.as_mut_ptr(), win.len()) };
                                self.construct_planned_native_from_regs(
                                    &win_slice, 0, 0, 2, class, &plan,
                                )?
                            }
                        }
                    };
                    match result {
                        Some(val) => val,
                        None => return Ok(PyClassRegStatus::Miss),
                    }
                }
                ClassCacheHit::PythonInit(plan) => {
                    *out_plan = Some(plan);
                    return Ok(PyClassRegStatus::PythonInit);
                }
                ClassCacheHit::PrimitiveVector(fast) => match argc {
                    0 => fast(self, &[])?,
                    1 => {
                        let a0 = &regs_ref[arg0 as usize];
                        if a0.is_unset() {
                            return Ok(PyClassRegStatus::Miss);
                        }
                        fast(self, std::slice::from_ref(a0))?
                    }
                    _ => {
                        let a0 = &regs_ref[arg0 as usize];
                        let a1 = &regs_ref[arg1 as usize];
                        if a0.is_unset() || a1.is_unset() {
                            return Ok(PyClassRegStatus::Miss);
                        }
                        if arg1 == arg0 + 1 {
                            fast(self, &(**regs_ref)[arg0 as usize..=arg1 as usize])?
                        } else {
                            let pair = [a0.clone(), a1.clone()];
                            fast(self, &pair)?
                        }
                    }
                },
                ClassCacheHit::Miss => return Ok(PyClassRegStatus::Miss),
            }
        };
        regs[dst as usize].assign_fast(value);
        Ok(PyClassRegStatus::Done)
    }

    /// Single-borrow warm hit dispatcher for `ValueKind::BuiltinFunction`
    /// cached vectorcalls at `Insn::CallReg` sites (`argc <= 2`, #4221).
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn try_exec_builtin_fn_vector_call_reg(
        &mut self,
        regs: &RegSlice,
        arg0: crate::bytecode::Reg,
        arg1: crate::bytecode::Reg,
        argc: u8,
        name: &'static str,
        code: &crate::bytecode::FnCode,
        call_site_pc: usize,
    ) -> Result<Option<Value>> {
        let fast = {
            let cache = code.call_builtin_cache.borrow();
            match cache.get(call_site_pc) {
                Some(CallBuiltinCacheEntry::Cached(entry))
                    if matches!(
                        entry.key,
                        super::formatting::CallBuiltinCacheKey::RegistryName(cached_name)
                            if cached_name == name
                    ) =>
                {
                    entry.fast.and_then(|(fast, min_a, max_a)| {
                        (min_a..=max_a).contains(&argc).then_some(fast)
                    })
                }
                _ => None,
            }
        };
        let Some(fast) = fast else {
            return Ok(None);
        };
        match argc {
            0 => fast(self, &[]).map(Some),
            1 => {
                let a0 = &regs[arg0 as usize];
                if a0.is_unset() {
                    return Ok(None);
                }
                fast(self, std::slice::from_ref(a0)).map(Some)
            }
            _ => {
                let a0 = &regs[arg0 as usize];
                let a1 = &regs[arg1 as usize];
                if a0.is_unset() || a1.is_unset() {
                    return Ok(None);
                }
                if arg1 == arg0 + 1 {
                    fast(self, &(**regs)[arg0 as usize..=arg1 as usize]).map(Some)
                } else {
                    let pair = [a0.clone(), a1.clone()];
                    fast(self, &pair).map(Some)
                }
            }
        }
    }

    #[inline(never)]
    fn bound_method_entry_matches_poly(
        handle: crate::interpreter::DirectBoundMethod,
        function: &Value,
        native: Option<&crate::interpreter::DirectBoundNativeRoute>,
    ) -> bool {
        handle.matches_bound_method_value(function, native)
    }

    #[inline(never)]
    unsafe fn try_exec_bound_direct_call_reg_2arg(
        handle: crate::interpreter::DirectBoundMethod,
        state_ref: &std::cell::RefCell<Box<dyn std::any::Any>>,
        regs: &RegSlice,
        arg0: crate::bytecode::Reg,
        arg1: crate::bytecode::Reg,
    ) -> Result<Option<Value>> {
        let a0 = &regs[arg0 as usize];
        let a1 = &regs[arg1 as usize];
        if a0.is_unset() || a1.is_unset() {
            return Ok(None);
        }
        if arg1 == arg0 + 1 {
            // SAFETY: Caller guarantees `state_ref` holds `BoundMethodState`.
            unsafe {
                Self::try_call_direct_bound_method_fast_state_verified(
                    handle,
                    state_ref,
                    &(**regs)[arg0 as usize..=arg1 as usize],
                )
            }
        } else {
            let pair = [a0.clone(), a1.clone()];
            // SAFETY: Caller guarantees `state_ref` holds `BoundMethodState`.
            unsafe {
                Self::try_call_direct_bound_method_fast_state_verified(handle, state_ref, &pair)
            }
        }
    }

    #[cold]
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn exec_bound_direct_call_reg_slow(
        &mut self,
        regs: &RegSlice,
        num_locals: crate::bytecode::Reg,
        func_reg: crate::bytecode::Reg,
        arg0: crate::bytecode::Reg,
        arg1: crate::bytecode::Reg,
        argc: u8,
        handle: crate::interpreter::DirectBoundMethod,
        code: &crate::bytecode::FnCode,
        call_site_pc: usize,
    ) -> Result<Value> {
        let mut args = smallvec::SmallVec::<[Value; 4]>::new();
        if argc >= 1 {
            args.push(vm_read(regs, arg0, num_locals)?);
        }
        if argc >= 2 {
            args.push(vm_read(regs, arg1, num_locals)?);
        }
        self.exec_bound_builtin_method_slow(
            regs,
            &regs[func_reg as usize],
            args,
            handle,
            code,
            call_site_pc,
        )
    }

    /// Single-borrow warm hit dispatcher for `ValueKind::BuiltinObject` bound
    /// methods at `Insn::CallReg` sites (`argc <= 2`, #4221, #4243, #4379).
    ///
    /// Returns a 1-byte [`BoundObjectRegStatus`] (zero `sret` slot) and writes
    /// the result directly into `regs[dst]` after dropping all borrows into
    /// `regs`.
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn try_exec_bound_object_call_reg(
        &mut self,
        regs: &mut RegSlice,
        ops: u64,
        func_reg: crate::bytecode::Reg,
        num_locals: crate::bytecode::Reg,
        state_ptr: *const std::cell::RefCell<Box<dyn std::any::Any>>,
        code: &crate::bytecode::FnCode,
        call_site_pc: usize,
    ) -> Result<BoundObjectRegStatus> {
        let dst = (ops & 0xFFFF) as u32;
        let arg0 = ((ops >> 16) & 0xFFFF) as u32;
        let arg1 = ((ops >> 32) & 0xFFFF) as u32;
        let argc = ((ops >> 48) & 0xFF) as u8;
        if argc == 1 {
            let mono_handle = {
                let cache = code.call_builtin_cache.borrow();
                match cache.get(call_site_pc) {
                    Some(CallBuiltinCacheEntry::BoundMethod(entry))
                        if entry.state_ptr.as_ptr() == state_ptr && entry.native.is_none() =>
                    {
                        Some(entry.handle)
                    }
                    _ => None,
                }
            };
            if let Some(handle) = mono_handle {
                if handle.is_gen_send() {
                    return Ok(BoundObjectRegStatus::GenSend);
                }
                let done = {
                    let regs_ref: &RegSlice = &*regs;
                    // SAFETY: `regs_ref[func_reg]` holds the live `Rc<BuiltinState>` for
                    // `state_ptr` and is immutable for the duration of this block.
                    let state_ref = unsafe { &*state_ptr };
                    let a0 = &regs_ref[arg0 as usize];
                    let value = if a0.is_unset() {
                        Value::unset()
                    } else {
                        // SAFETY: `entry.state_ptr == state_ptr` verified `BoundMethodState`,
                        // and `!a0.is_unset()` was checked above.
                        unsafe {
                            Self::try_call_direct_bound_method_fast_1arg_state_verified(
                                handle, state_ref, a0,
                            )
                        }?
                    };
                    if !value.is_unset() {
                        value
                    } else {
                        self.exec_bound_direct_call_reg_slow(
                            regs_ref,
                            num_locals,
                            func_reg,
                            arg0,
                            arg1,
                            argc,
                            handle,
                            code,
                            call_site_pc,
                        )?
                    }
                };
                regs[dst as usize].assign_fast(done);
                return Ok(BoundObjectRegStatus::Done);
            }
        }
        let result = {
            let regs_ref: &RegSlice = &*regs;
            // SAFETY: `regs_ref[func_reg]` holds the live `Rc<BuiltinState>` for
            // `state_ptr` and is immutable for the duration of this borrow.
            let state_ref = unsafe { &*state_ptr };
            #[derive(Clone, Copy)]
            enum BoundCacheHit {
                Direct(crate::interpreter::DirectBoundMethod),
                Native {
                    registration: &'static crate::builtin_registry::BuiltinReg,
                    fast_method:
                        Option<crate::interpreter::builtin_methods::DirectNativeMethodFastFn>,
                    publishes_vm_line: bool,
                },
                GenSend,
                Miss,
            }
            let hit = {
                let cache = code.call_builtin_cache.borrow();
                match cache.get(call_site_pc) {
                    Some(CallBuiltinCacheEntry::BoundMethod(entry))
                        if entry.state_ptr.as_ptr() == state_ptr
                            || Self::bound_method_entry_matches_poly(
                                entry.handle,
                                &regs_ref[func_reg as usize],
                                entry.native.as_deref(),
                            ) =>
                    {
                        match &entry.native {
                            None => {
                                if !entry.handle.is_gen_send() {
                                    BoundCacheHit::Direct(entry.handle)
                                } else if argc == 1 {
                                    BoundCacheHit::GenSend
                                } else {
                                    BoundCacheHit::Miss
                                }
                            }
                            Some(route) => {
                                // SAFETY: `entry.state_ptr == state_ptr` or
                                // `bound_method_entry_matches_poly` proved
                                // `state_ref` holds `BoundMethodState`.
                                match unsafe {
                                    route.validate_no_clone_from_verified_state(state_ref)
                                } {
                                    Some(Some((registration, fast_method, publishes_vm_line))) => {
                                        BoundCacheHit::Native {
                                            registration,
                                            fast_method,
                                            publishes_vm_line,
                                        }
                                    }
                                    Some(None) | None => BoundCacheHit::Miss,
                                }
                            }
                        }
                    }
                    _ => BoundCacheHit::Miss,
                }
            };
            match hit {
                BoundCacheHit::Direct(handle) => {
                    let fast_res = match argc {
                        1 => {
                            let a0 = &regs_ref[arg0 as usize];
                            if a0.is_unset() {
                                None
                            } else {
                                // SAFETY: Verified `BoundMethodState` and initialized `a0`.
                                let val = unsafe {
                                    Self::try_call_direct_bound_method_fast_1arg_state_verified(
                                        handle, state_ref, a0,
                                    )
                                }?;
                                (!val.is_unset()).then_some(val)
                            }
                        }
                        0 => {
                            // SAFETY: Verified `BoundMethodState`.
                            unsafe {
                                Self::try_call_direct_bound_method_fast_0arg_state_verified(
                                    handle, state_ref,
                                )
                            }?
                        }
                        _ => {
                            // SAFETY: Verified `BoundMethodState`.
                            unsafe {
                                Self::try_exec_bound_direct_call_reg_2arg(
                                    handle, state_ref, regs_ref, arg0, arg1,
                                )
                            }?
                        }
                    };
                    if let Some(value) = fast_res {
                        value
                    } else {
                        self.exec_bound_direct_call_reg_slow(
                            regs_ref,
                            num_locals,
                            func_reg,
                            arg0,
                            arg1,
                            argc,
                            handle,
                            code,
                            call_site_pc,
                        )?
                    }
                }
                BoundCacheHit::Native {
                    registration,
                    fast_method,
                    publishes_vm_line,
                } => {
                    let mut fast_done = None;
                    if let Some(fast_fn) = fast_method
                        && !publishes_vm_line
                    {
                        fast_done = match argc {
                            0 => unsafe {
                                self.call_bound_native_fast_state_verified(fast_fn, state_ref, &[])
                            }?,
                            1 => {
                                let a0 = &regs_ref[arg0 as usize];
                                if a0.is_unset() {
                                    None
                                } else {
                                    unsafe {
                                        self.call_bound_native_fast_state_verified(
                                            fast_fn,
                                            state_ref,
                                            std::slice::from_ref(a0),
                                        )
                                    }?
                                }
                            }
                            _ => {
                                let a0 = &regs_ref[arg0 as usize];
                                let a1 = &regs_ref[arg1 as usize];
                                if a0.is_unset() || a1.is_unset() {
                                    None
                                } else if arg1 == arg0 + 1 {
                                    unsafe {
                                        self.call_bound_native_fast_state_verified(
                                            fast_fn,
                                            state_ref,
                                            &(**regs_ref)[arg0 as usize..=arg1 as usize],
                                        )
                                    }?
                                } else {
                                    let pair = [a0.clone(), a1.clone()];
                                    unsafe {
                                        self.call_bound_native_fast_state_verified(
                                            fast_fn, state_ref, &pair,
                                        )
                                    }?
                                }
                            }
                        };
                    }
                    if let Some(value) = fast_done {
                        value
                    } else {
                        // SAFETY: `state_ref` holds `BoundMethodState`. Release the
                        // borrow before running generic native dispatch that may
                        // re-enter Python.
                        let receiver =
                            unsafe { Self::clone_bound_receiver_state_verified(state_ref) };
                        let mut reg_fast_done = None;
                        if let Some(fast) = registration.fast
                            && !publishes_vm_line
                        {
                            let total = argc.saturating_add(1);
                            if (registration.min_arity..=registration.max_arity).contains(&total) {
                                let res = match argc {
                                    0 => fast(self, std::slice::from_ref(&receiver)),
                                    1 => {
                                        let a0 = vm_read(regs_ref, arg0, num_locals)?;
                                        fast(self, &[receiver.clone(), a0])
                                    }
                                    _ => {
                                        let a0 = vm_read(regs_ref, arg0, num_locals)?;
                                        let a1 = vm_read(regs_ref, arg1, num_locals)?;
                                        fast(self, &[receiver.clone(), a0, a1])
                                    }
                                };
                                reg_fast_done = Some(res?);
                            }
                        }
                        if let Some(value) = reg_fast_done {
                            value
                        } else {
                            // Stack-staged `[ExpandedCallArg; 1..=3]` lane for
                            // `reg.dispatch`-only bound native methods (`bio.seek`,
                            // `bio.tell`, `sio.seek`, `bio.read`, `bio.readinto`, etc.,
                            // #4229), matching `exec_bound_native_validated_hit` without
                            // bouncing through `#[cold] call_reg_cached_slow`.
                            debug_assert!(argc <= 2);
                            let mut stack_args = [
                                ExpandedCallArg {
                                    name: None,
                                    value: receiver,
                                },
                                ExpandedCallArg {
                                    name: None,
                                    value: Value::unset(),
                                },
                                ExpandedCallArg {
                                    name: None,
                                    value: Value::unset(),
                                },
                            ];
                            if argc >= 1 {
                                stack_args[1].value = vm_read(regs_ref, arg0, num_locals)?;
                                if argc >= 2 {
                                    stack_args[2].value = vm_read(regs_ref, arg1, num_locals)?;
                                }
                            }
                            let arg_count = 1 + usize::from(argc);
                            let cur_line = code.line_at(call_site_pc);
                            if publishes_vm_line {
                                pyrust_core::set_current_vm_line(cur_line);
                                pyrust_core::set_current_vm_pc(call_site_pc as u32);
                            }
                            if cur_line != 0 {
                                self.cold
                                    .call_site_lines
                                    .push((regs_ref.non_null_ptr().as_ptr(), cur_line));
                            }
                            let res = (registration.dispatch)(self, &stack_args[..arg_count]);
                            if cur_line != 0 {
                                self.cold.call_site_lines.pop();
                            }
                            res?
                        }
                    }
                }
                BoundCacheHit::GenSend => return Ok(BoundObjectRegStatus::GenSend),
                BoundCacheHit::Miss => return Ok(BoundObjectRegStatus::Miss),
            }
        };
        regs[dst as usize].assign_fast(result);
        Ok(BoundObjectRegStatus::Done)
    }

    /// Cold fallback for `Insn::CallReg` (`argc <= 2`, #4221): enforces exact
    /// left-to-right `vm_read` (`func`, then `arg0`, then `arg1`), probes and
    /// populates `code.call_builtin_cache` at `call_site`, publishes
    /// `call_site_lines`, and runs `call_with_builtin_site_cache`.
    #[cold]
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn call_reg_cached_slow(
        &mut self,
        regs: &RegSlice,
        num_locals: crate::bytecode::Reg,
        func_reg: crate::bytecode::Reg,
        arg0: crate::bytecode::Reg,
        arg1: crate::bytecode::Reg,
        argc: u8,
        code: &crate::bytecode::FnCode,
        call_site: usize,
    ) -> Result<Value> {
        let function = vm_read(regs, func_reg, num_locals)?;
        let mut buffer = std::mem::take(&mut self.call_arg_buf);
        buffer.clear();
        let fill_result: Result<()> = (|| {
            if argc >= 1 {
                buffer.push(ExpandedCallArg {
                    name: None,
                    value: vm_read(regs, arg0, num_locals)?,
                });
            }
            if argc >= 2 {
                buffer.push(ExpandedCallArg {
                    name: None,
                    value: vm_read(regs, arg1, num_locals)?,
                });
            }
            Ok(())
        })();
        if let Err(error) = fill_result {
            buffer.clear();
            self.call_arg_buf = buffer;
            return Err(error);
        }
        let probe = if self.vm_hooks_flags & VM_HOOK_PROFILE == 0 {
            Self::probe_builtin_call_cache(code, call_site, &function, None)
        } else {
            BuiltinCallProbe::Uncacheable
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
                .push((regs.non_null_ptr().as_ptr(), current_line));
        }
        let result = self.call_with_builtin_site_cache(code, call_site, function, &buffer, probe);
        if pushed_line {
            self.cold.call_site_lines.pop();
        }
        buffer.clear();
        self.call_arg_buf = buffer;
        result
    }
}

/// Outcome of unified single-borrow `PyClass` fast-path dispatch (#4221).
pub(super) enum PyClassCallOutcome {
    Done(Value),
    PythonInit(Rc<crate::interpreter::PlainClassPlan>),
    Miss,
}

/// Compact 1-byte status for [`Interpreter::try_exec_py_class_call_reg`]
/// so `Result<PyClassRegStatus>` stays `16 B` in registers with zero `sret`
/// stack slot (#4379).
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PyClassRegStatus {
    Done = 0,
    PythonInit = 1,
    Miss = 2,
}

/// Compact 1-byte status for [`Interpreter::try_exec_bound_object_call_reg`]
/// so `Result<BoundObjectRegStatus>` stays `16 B` in registers with zero
/// `sret` stack slot (#4379).
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BoundObjectRegStatus {
    Done = 0,
    GenSend = 1,
    Miss = 2,
}

/// 1-argument vectorcall fast entry for exact `type(x)` (issue #3821).
///
/// Mirrors CPython's `CALL_NO_KW_TYPE_1`: returns the actual runtime class
/// (`value_class(&args[0])`) without allocating an expanded argument slice or
/// consulting `__class__`. Other arities (including 3-argument class creation
/// `type(name, bases, ns)`) and keyword calls miss the `1..=1` vectorcall
/// guard and stay on the cached Expanded `dispatch` path.
fn type_one_arg_vectorcall(_interp: &mut Interpreter, args: &[Value]) -> Result<Value> {
    debug_assert_eq!(args.len(), 1);
    Ok(crate::interpreter::value_class(&args[0]))
}

#[inline]
fn should_lend_builtin_call_arguments(function: &Value, arguments: &[Value]) -> bool {
    matches!(function.kind(), ValueKind::BuiltinFunction(_))
        && arguments.iter().any(Value::is_heap_tuple)
}

#[cfg(test)]
mod type_one_arg_vectorcall_tests {
    use super::{
        BuiltinCallCacheMiss, BuiltinCallProbe, BuiltinVectorcallDispatch, CallBuiltinCacheEntry,
        Interpreter, PyDict, Rc, RegSlice, Result, Value, ValueKind, type_one_arg_vectorcall,
    };
    use crate::bytecode::{FnCode, Insn};

    fn make_call_code(argc: u8) -> FnCode {
        FnCode {
            insns: vec![Insn::Call(0, argc), Insn::Return(0)],
            descs: Vec::new(),
            filename: std::sync::Arc::from("<test>"),
            qualname: std::sync::Arc::from("<module>"),
            lineno_table: crate::bytecode::LinenoTable::empty(),
            col_table: crate::bytecode::ColTable::empty(),
            first_lineno: 0,
            consts: vec![],
            names: vec![],
            num_regs: crate::bytecode::Reg::from(argc) + 1,
            num_iters: 0,
            num_locals: crate::bytecode::Reg::from(argc) + 1,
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

    fn run_site(code: &FnCode, function: Value, args: Vec<Value>) -> Result<Value> {
        let mut interp = Interpreter::default();
        let mut regs = Vec::with_capacity(args.len() + 1);
        regs.push(function);
        regs.extend(args);
        let regs_slice = unsafe { RegSlice::from_raw(regs.as_mut_ptr(), regs.len()) };
        interp.run_bytecode(code, regs_slice)
    }

    #[test]
    fn type_one_arg_populates_vectorcall_fast_entry() {
        let type_cls = crate::interpreter::type_class_singleton();
        let type_val = Value::py_class(Rc::clone(&type_cls));
        let int_cls = crate::interpreter::primitive_class_by_name("int").expect("int class");
        let code = make_call_code(1);

        // Zero-dispatch 1-arg `type(x)` with hooks clear (#4029): holding an
        // exclusive borrow of `call_builtin_cache` proves `Insn::Call(0, 1)`
        // returns `int` without probing or populating the per-PC call cache.
        {
            let _exclusive_cache_borrow = code.call_builtin_cache.borrow_mut();
            let direct = run_site(&code, type_val.clone(), vec![Value::int(42)])
                .expect("zero-dispatch type(42) must succeed without touching call_builtin_cache");
            assert!(matches!(direct.kind(), ValueKind::PyClass(c) if Rc::ptr_eq(c, &int_cls)));
        }
        assert!(code.call_builtin_cache.borrow().get(0).is_none());

        // The cached fallback path (`call_positional_cached`) must still
        // populate the 1-arg vectorcall fast entry for `type`.
        let mut warm_interp = Interpreter::default();
        let mut warm_regs = vec![type_val.clone(), Value::int(42)];
        let mut warm_slice = unsafe { RegSlice::from_raw(warm_regs.as_mut_ptr(), warm_regs.len()) };
        let first = warm_interp
            .call_positional_cached(
                &mut warm_slice,
                code.num_locals,
                0,
                1,
                type_val.clone(),
                &code,
                0,
                super::PositionalCallCacheProbe::Unprobed,
            )
            .expect("cached fallback type(42) must succeed");
        assert!(matches!(first.kind(), ValueKind::PyClass(c) if Rc::ptr_eq(c, &int_cls)));

        match code.call_builtin_cache.borrow().get(0) {
            Some(CallBuiltinCacheEntry::Cached(entry)) => {
                assert!(matches!(
                    &entry.key,
                    crate::interpreter::formatting::CallBuiltinCacheKey::PrimitiveClass(cached)
                        if cached.as_ptr() == Rc::as_ptr(&type_cls)
                ));
                let Some((fast, min_arity, max_arity)) = entry.fast else {
                    panic!("type cache entry must install 1-arg vectorcall fast entry");
                };
                assert_eq!((min_arity, max_arity), (1, 1));
                assert!(std::ptr::fn_addr_eq(
                    fast,
                    type_one_arg_vectorcall as BuiltinVectorcallDispatch
                ));
            }
            other => panic!("expected cached primitive entry for type, got {other:?}"),
        }

        let probe =
            Interpreter::probe_builtin_vectorcall(&code, 0, &type_val, &[Value::string("a")]);
        let BuiltinCallProbe::Vector(fast) = probe else {
            panic!("warm 1-arg type(x) probe must return Vector");
        };
        let mut interp = Interpreter::default();
        let str_result = fast(&mut interp, &[Value::string("a")]).expect("vectorcall must succeed");
        let str_cls = crate::interpreter::primitive_class_by_name("str").expect("str class");
        assert!(matches!(str_result.kind(), ValueKind::PyClass(c) if Rc::ptr_eq(c, &str_cls)));
    }

    #[test]
    fn type_vectorcall_falls_back_for_other_arities_unset_and_subclasses() {
        let type_cls = crate::interpreter::type_class_singleton();
        let type_val = Value::py_class(Rc::clone(&type_cls));
        let code = make_call_code(1);

        // Zero-dispatch 1-arg `type(None)` succeeds without populating the cache,
        // while an unset argument register falls through to raise UnboundLocalError.
        let direct_none = run_site(&code, type_val.clone(), vec![Value::none()])
            .expect("zero-dispatch type(None) must succeed");
        let none_cls =
            crate::interpreter::primitive_class_by_name("NoneType").expect("NoneType class");
        assert!(matches!(direct_none.kind(), ValueKind::PyClass(c) if Rc::ptr_eq(c, &none_cls)));
        let unset_err = run_site(&code, type_val.clone(), vec![Value::unset()])
            .expect_err("type(<unset>) must fall through and raise NameError");
        assert!(unset_err.class_name_is("NameError"));

        // Populate the per-PC cache via `call_positional_cached` so every
        // `probe_builtin_vectorcall` guard below is exercised on a warm entry.
        let mut warm_interp = Interpreter::default();
        let mut warm_regs = vec![type_val.clone(), Value::none()];
        let mut warm_slice = unsafe { RegSlice::from_raw(warm_regs.as_mut_ptr(), warm_regs.len()) };
        warm_interp
            .call_positional_cached(
                &mut warm_slice,
                code.num_locals,
                0,
                1,
                type_val.clone(),
                &code,
                0,
                super::PositionalCallCacheProbe::Unprobed,
            )
            .expect("warm-up cached type(None) must succeed");

        assert!(matches!(
            Interpreter::probe_builtin_vectorcall(&code, 0, &type_val, &[]),
            BuiltinCallProbe::Expanded(_)
        ));
        assert!(matches!(
            Interpreter::probe_builtin_vectorcall(
                &code,
                0,
                &type_val,
                &[Value::int(1), Value::int(2)]
            ),
            BuiltinCallProbe::Expanded(_)
        ));
        assert!(matches!(
            Interpreter::probe_builtin_vectorcall(
                &code,
                0,
                &type_val,
                &[
                    Value::string("Dyn"),
                    Value::tuple(Vec::new()),
                    Value::dict(PyDict::default()),
                ],
            ),
            BuiltinCallProbe::Expanded(_)
        ));
        assert!(matches!(
            Interpreter::probe_builtin_vectorcall(&code, 0, &type_val, &[Value::unset()]),
            BuiltinCallProbe::Expanded(_)
        ));
        assert!(matches!(
            Interpreter::probe_builtin_call_cache(&code, 0, &type_val, None),
            BuiltinCallProbe::Expanded(_)
        ));

        let sub_meta = pyrust_core::PyClass::new(
            "SubMeta".to_string(),
            "SubMeta".to_string(),
            Some(Rc::clone(&type_cls)),
            indexmap::IndexMap::new(),
        );
        let sub_meta_rc = Rc::new(std::cell::RefCell::new(sub_meta));
        assert!(
            Interpreter::try_direct_unary_type_call(
                Rc::as_ptr(&sub_meta_rc) as usize,
                &Value::int(1),
            )
            .is_none(),
            "type subclass must miss the canonical 1-arg type(x) zero-dispatch arm"
        );
        let sub_meta_val = Value::py_class(sub_meta_rc);
        assert!(matches!(
            Interpreter::probe_builtin_vectorcall(&code, 0, &sub_meta_val, &[Value::int(1)]),
            BuiltinCallProbe::EligibleMiss(BuiltinCallCacheMiss::Class)
        ));
    }

    #[test]
    fn type_one_arg_vectorcall_returns_actual_class_and_respects_profile_hook() {
        let mut interp = Interpreter::default();
        let source = r#"
import sys

class Fake:
    @property
    def __class__(self):
        return int

def get_type(x):
    return type(x)

# Warm up the call site to install the 1-arg vectorcall entry.
out = [get_type(i) for i in (1, "a", None, Fake())]
assert out[0] is int and out[1] is str and out[2] is type(None) and out[3] is Fake
assert Fake().__class__ is int

events = []
def prof(frame, event, arg):
    if event in ("call", "return"):
        events.append((event, frame.f_code.co_name))
    elif event in ("c_call", "c_return"):
        events.append((event, getattr(arg, "__name__", str(arg))))

def call_one(fn, arg):
    return fn(arg)

# Warm call_one with type(x) before enabling profiling.
for v in (1, 2, 3):
    assert call_one(type, v) is int

sys.setprofile(prof)
try:
    t1 = get_type(99)
    t2 = call_one(type, Fake())
    n = call_one(len, [1, 2])
finally:
    sys.setprofile(None)

assert t1 is int
assert t2 is Fake
assert n == 2
assert ("call", "get_type") in events
assert ("return", "get_type") in events
assert ("c_call", "len") in events
assert ("c_return", "len") in events
"#;
        interp
            .exec_source(source, None, None)
            .expect("profiling + __class__ test must pass");
    }

    #[test]
    fn py_class_call_reg_status_handles_native_init_fast_and_aliasing() {
        let mut interp = Interpreter::default();
        interp
            .exec_source(
                "import io\ndef make(d):\n    cls = io.BytesIO\n    cls = cls(d)\n    return cls\nfor _ in range(5):\n    make(b'abc')\n",
                None,
                None,
            )
            .expect("warmup must succeed");
        let make_fn = interp.lookup_name("make").unwrap().expect("make global");
        let ValueKind::UserFunction(uf) = make_fn.kind() else {
            panic!("expected UserFunction");
        };
        let code = uf
            .precompiled_code
            .as_deref()
            .and_then(|any| any.downcast_ref::<FnCode>())
            .expect("FnCode");
        let Some((call_pc, dst, func, arg0, arg1, argc)) =
            code.insns
                .iter()
                .enumerate()
                .find_map(|(pc, insn)| match insn {
                    Insn::CallReg {
                        dst,
                        func,
                        arg0,
                        arg1,
                        argc,
                    } => Some((pc, *dst, *func, *arg0, *arg1, *argc)),
                    _ => None,
                })
        else {
            panic!("expected CallReg inside make()");
        };
        let io_mod = interp.lookup_name("io").unwrap().expect("io module");
        let bytes_io_cls = interp
            .get_attr(&io_mod, "BytesIO")
            .expect("io.BytesIO attr");
        let mut regs = vec![Value::unset(); code.num_regs as usize];
        regs[func as usize] = bytes_io_cls;
        regs[arg0 as usize] = Value::bytes_from_slice(b"hello");
        // SAFETY: `regs` stays allocated and unaliased for the duration of `reg_slice`.
        let mut reg_slice = unsafe { RegSlice::from_raw(regs.as_mut_ptr(), regs.len()) };
        let ops = u64::from(dst)
            | (u64::from(arg0) << 16)
            | (u64::from(arg1) << 32)
            | (u64::from(argc) << 48);
        let mut out_plan = None;
        let status = interp
            .try_exec_py_class_call_reg(
                &mut reg_slice,
                ops,
                u32::from(func),
                code.num_locals,
                code,
                call_pc,
                &mut out_plan,
            )
            .expect("CallReg BytesIO must succeed");
        assert_eq!(status, super::PyClassRegStatus::Done);
        assert!(out_plan.is_none());
        assert!(!regs[dst as usize].is_unset());
        let gv = interp
            .get_attr(&regs[dst as usize], "getvalue")
            .expect("getvalue");
        let out = interp
            .call_function_expanded(gv, &[])
            .expect("call getvalue");
        assert_eq!(out.as_bytes(), Some(b"hello".as_slice()));
    }
}
