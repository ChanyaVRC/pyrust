// Fused zero-argument `super().name(...)` call (#3424).
//
// The compiler lowers `super().name(args)` to
//
//     LoadGlobal       callee <- `super`
//     LoadSuperMethod  func, recv <- callee, `name`
//     ...argument evaluation...
//     CallSuperMethod  dst <- func, recv, args
//
// The generic sequence it replaces allocates a `super` object, linearizes the
// receiver's MRO to find `name`, allocates a bound method, and calls it. The
// resolved form does none of that: the method comes from a per-site cache
// keyed by the receiver class and the defining class, and is entered with the
// receiver as its first argument.
//
// Whatever the resolved form cannot prove falls back to the generic sequence,
// executed by the same code that runs an unfused `super()` call and a
// `CallMethod`, so every error, descriptor, and rebinding keeps its behaviour.

impl Interpreter {
    /// Resolved form of `Insn::LoadSuperMethod`: the `(function, receiver)`
    /// pair to call, or `None` to take the generic form.
    ///
    /// `callee` is the value `LoadGlobal super` produced. The frame's
    /// `__class__` cell and first argument are read through
    /// `resolve_zero_arg_super`, the same service the `super` builtin uses, so
    /// both forms always see the same class and receiver — including inside
    /// comprehensions, closures, and generators.
    ///
    /// Declines (returns `None`, without raising) when:
    /// - `callee` is not the canonical builtin `super`;
    /// - a trace or profile hook is installed (the builtin call is an
    ///   observable `c_call` event);
    /// - zero-argument `super()` itself would fail, or the first argument is
    ///   not a user instance (a classmethod's `cls`);
    /// - the lookup does not resolve to a plain Python function.
    #[inline]
    pub(super) fn try_load_super_method(
        &self,
        callee: &Value,
        name_idx: u16,
        code: &crate::bytecode::FnCode,
        call_site_pc: usize,
    ) -> Option<(Value, Value)> {
        use crate::bytecode::SuperMethodProbe;

        if self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS != 0 {
            return None;
        }
        let Some(pyrust_core::Opaque::PyClass(callee_class)) =
            callee.as_some().and_then(Value::as_opaque)
        else {
            return None;
        };
        // Keep the receiver/class, environment, and site-cache borrows
        // strictly sequential and short-lived so the hit path holds no nested
        // `RefCell` guards across lookup or `recv_ref.clone()`.
        let Ok(recv_ref) = fast_zero_arg_super_first_arg_ref(self, code) else {
            if code
                .super_method_cache
                .borrow()
                .get(call_site_pc)
                .is_some_and(crate::bytecode::SuperMethodSite::is_generic)
            {
                return None;
            }
            return self.try_load_super_method_miss(
                callee_class,
                name_idx,
                code,
                call_site_pc,
                None,
            );
        };
        let Some(instance) = recv_ref.as_py_instance_rc() else {
            if code
                .super_method_cache
                .borrow()
                .get(call_site_pc)
                .is_some_and(crate::bytecode::SuperMethodSite::is_generic)
            {
                return None;
            }
            return self.try_load_super_method_miss(
                callee_class,
                name_idx,
                code,
                call_site_pc,
                None,
            );
        };
        let (self_class_ptr, class_version) = {
            let instance_ref = instance.borrow();
            let ptr = Rc::as_ptr(&instance_ref.class);
            let ver = instance_ref.class.borrow().mutation_version.get();
            (ptr, ver)
        };
        let (namespace_id, structure_version, cache_disabled) = {
            let env = self.env.borrow();
            let (ns_id, _, struct_ver, _, disabled) = env.namespace_cache_snapshot();
            (ns_id, struct_ver, disabled)
        };
        let probe = {
            let cache = code.super_method_cache.borrow();
            match cache.get(call_site_pc) {
                Some(site) if site.is_generic() => return None,
                Some(site) if !cache_disabled => site.probe_with_cached_class(
                    callee_class,
                    &self.env,
                    namespace_id,
                    structure_version,
                    self_class_ptr,
                    class_version,
                ),
                _ => None,
            }
        };
        match probe {
            Some(SuperMethodProbe::Method(function)) => Some((function, recv_ref.clone())),
            Some(SuperMethodProbe::NotPlainMethod) => None,
            Some(SuperMethodProbe::Miss) => self.try_load_super_method_miss(
                callee_class,
                name_idx,
                code,
                call_site_pc,
                Some(recv_ref.clone()),
            ),
            None => {
                self.try_load_super_method_miss(callee_class, name_idx, code, call_site_pc, None)
            }
        }
    }

    /// Cold miss path for [`Self::try_load_super_method`]: verifies `callee` is
    /// the canonical `super` singleton, resolves `__class__` from `self.env`,
    /// probes the method table, and records any fresh MRO resolution and
    /// `__class__` memo into `code.super_method_cache` (#3925).
    #[cold]
    #[inline(never)]
    fn try_load_super_method_miss(
        &self,
        callee_class: &Rc<std::cell::RefCell<pyrust_core::PyClass>>,
        name_idx: u16,
        code: &crate::bytecode::FnCode,
        call_site_pc: usize,
        receiver: Option<Value>,
    ) -> Option<(Value, Value)> {
        use crate::bytecode::SuperMethodProbe;

        // `super` is a real class (issue #3816); only this thread's exact
        // singleton is the real `super`: a module-level rebinding, a
        // `builtins.super` patch, a subclass, or a shadowing local all load
        // some other value.
        if !crate::interpreter::BuiltinTypeClass::Super.is_singleton(callee_class) {
            return None;
        }
        let receiver = match receiver {
            Some(receiver) => receiver,
            None => resolve_zero_arg_super_first_arg(self)?,
        };
        let instance = receiver.as_py_instance_rc()?;
        let (start_class, class_cacheable) = resolve_zero_arg_super_class_uncached(self)?;
        let (self_class, class_version) = {
            let instance_ref = instance.borrow();
            let version = instance_ref.class.borrow().mutation_version.get();
            (Rc::clone(&instance_ref.class), version)
        };
        let (namespace_id, structure_version) = if class_cacheable {
            let env = self.env.borrow();
            let (ns_id, _, struct_ver, _, _) = env.namespace_cache_snapshot();
            (ns_id, struct_ver)
        } else {
            (0, u64::MAX)
        };

        let probe = {
            let cache = code.super_method_cache.borrow();
            match cache.get(call_site_pc) {
                Some(site) => site.probe(&self_class, &start_class, class_version),
                None => SuperMethodProbe::Miss,
            }
        };
        match probe {
            SuperMethodProbe::Method(function) => {
                if class_cacheable
                    && let Some(site) = code
                        .super_method_cache
                        .borrow_mut()
                        .entry_or_default(call_site_pc)
                {
                    site.record_class_memo(
                        &self.env,
                        namespace_id,
                        structure_version,
                        &start_class,
                    );
                }
                return Some((function, receiver));
            }
            SuperMethodProbe::NotPlainMethod => return None,
            SuperMethodProbe::Miss => {}
        }

        // Resolve once along the MRO, then remember the answer — also when it
        // is "not a plain method", so such a site stops paying for the walk.
        let name = code.names.get(name_idx as usize)?.as_str();
        let target = super_plain_method(&start_class, instance, name);
        let class_memo_env =
            class_cacheable.then_some((&self.env, namespace_id, structure_version));
        if let Some(site) = code
            .super_method_cache
            .borrow_mut()
            .entry_or_default(call_site_pc)
        {
            site.record(
                callee_class,
                &self_class,
                &start_class,
                class_version,
                target.as_ref(),
                class_memo_env,
            );
        }
        target.map(|function| (function, receiver))
    }

    /// CPython 3.12 `LOAD_SUPER_ATTR` loads the first positional parameter via
    /// `LOAD_FAST`/`LOAD_DEREF` before dispatching `super().attr`, so a deleted
    /// `self` inside a method raises `UnboundLocalError` rather than
    /// `RuntimeError: super(): arg[0] deleted`.
    #[cold]
    #[inline(never)]
    fn check_super_attr_deleted_first_arg(&self, callee: &Value) -> Result<()> {
        let is_builtin_super = matches!(
            callee.as_some().and_then(Value::as_opaque),
            Some(pyrust_core::Opaque::PyClass(cls))
                if crate::interpreter::BuiltinTypeClass::Super.is_singleton(cls)
        );
        if is_builtin_super
            && let crate::interpreter::ZeroArgSuperFirstArg::Deleted(param_name) =
                crate::interpreter::resolve_zero_arg_super_first_arg_status(self)
            && crate::interpreter::lookup_name_in_env(&self.env, "__class__")?.is_some()
        {
            return Err(PyError::named(
                "UnboundLocalError",
                format!(
                    "cannot access local variable '{param_name}' where it is not associated with a value"
                ),
            ));
        }
        Ok(())
    }

    /// Generic form of `Insn::LoadSuperMethod`: call `R[callee]` with no
    /// arguments, exactly as the `Call(callee, 0)` this instruction replaces.
    #[inline(never)]
    pub(super) fn call_super_callee(
        &mut self,
        regs: &mut RegSlice,
        num_locals: crate::bytecode::Reg,
        callee: crate::bytecode::Reg,
        code: &crate::bytecode::FnCode,
        call_site_pc: usize,
    ) -> Result<Value> {
        let function = vm_read(regs, callee, num_locals)?;
        self.check_super_attr_deleted_first_arg(&function)?;
        // Same dispatch ladder as the plain `Call` arm: a cached vectorcall
        // entry runs directly, and a profiled builtin call stays observable by
        // bypassing the call-site cache.
        let profile_disabled = self.vm_hooks_flags & VM_HOOK_PROFILE == 0;
        let probe = match Self::probe_builtin_vectorcall(code, call_site_pc, &function, &[]) {
            BuiltinCallProbe::Vector(dispatch) if profile_disabled => {
                return dispatch(self, &[]);
            }
            probe if profile_disabled => probe,
            _ => BuiltinCallProbe::Uncacheable,
        };
        self.call_positional_cached(
            regs,
            num_locals,
            callee,
            0,
            function,
            code,
            call_site_pc,
            PositionalCallCacheProbe::Probed(probe),
        )
    }

    /// The function a resolved `LoadSuperMethod` left in `R[func]` (its
    /// receiver is `R[recv]`), or `None` for the generic form, whose `R[recv]`
    /// is `None` and never an instance.
    #[inline(always)]
    pub(super) fn resolved_super_method(
        regs: &RegSlice,
        func: crate::bytecode::Reg,
        recv: crate::bytecode::Reg,
    ) -> Option<Rc<UserFunction>> {
        regs[recv as usize].as_py_instance_rc()?;
        match regs[func as usize].as_opaque()? {
            pyrust_core::Opaque::UserFunction(function)
                if !matches!(function.kind, pyrust_core::UserFunctionKind::Builtin(_)) =>
            {
                Some(Rc::clone(function))
            }
            _ => None,
        }
    }

    /// Single-borrow fast path for fused `CallSuperMethod` (#4246).
    ///
    /// Performs ONE `self.env.borrow()` to both validate
    /// `global_cache[super_name_idx]` (zero-clone `PyClass` pointer) and
    /// snapshot `(namespace_id, structure_version)`, borrows `self` from the
    /// active frame via `fast_zero_arg_super_first_arg_ref` without cloning,
    /// probes `SuperMethodSite::probe_with_cached_class_tramp` for a direct
    /// `Weak<UserFunction>::upgrade()`, and clones `self` ONCE for direct
    /// trampoline entry.
    #[inline(always)]
    pub(super) fn try_resolve_fused_super_tramp(
        &self,
        super_name_idx: u16,
        code: &crate::bytecode::FnCode,
        call_site_pc: usize,
    ) -> Option<(Rc<UserFunction>, Value)> {
        if self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS != 0 {
            return None;
        }
        let (callee_class_ptr, namespace_id, structure_version) = {
            let env = self.env.borrow();
            let snapshot = env.namespace_cache_snapshot();
            if snapshot.4 {
                return None;
            }
            let ptr = code
                .global_cache
                .borrow()
                .get(super_name_idx as usize)?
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
            (ptr, snapshot.0, snapshot.2)
        };
        let recv_ref = fast_zero_arg_super_first_arg_ref(self, code).ok()?;
        let instance = recv_ref.as_py_instance_rc()?;
        let (self_class_ptr, class_version) = {
            let instance_ref = instance.borrow();
            let ptr = Rc::as_ptr(&instance_ref.class);
            let ver = instance_ref.class.borrow().mutation_version.get();
            (ptr, ver)
        };
        let function = {
            let cache = code.super_method_cache.borrow();
            cache.get(call_site_pc)?.probe_with_cached_class_tramp(
                callee_class_ptr,
                &self.env,
                namespace_id,
                structure_version,
                self_class_ptr,
                class_version,
            )?
        };
        Some((function, recv_ref.clone()))
    }

    /// Cold fallback for fused `CallSuperMethod` (#4246), preserving exact
    /// CPython 3.12 left-to-right evaluation order:
    /// 1. `LoadGlobal(super_name_idx)` (populates `code.global_cache`);
    /// 2. `try_load_super_method` (populates `code.super_method_cache`) or
    ///    generic `callee()` + `get_attr(&proxy, name)` BEFORE reading args;
    /// 3. read `args_base..args_base+nargs` (raising exact `UnboundLocalError`
    ///    for unset locals AFTER `super().name` succeeds);
    /// 4. invoke the method.
    #[cold]
    #[inline(never)]
    pub(super) fn exec_fused_super_call_slow(
        &mut self,
        desc: crate::bytecode::CallSuperMethodDesc,
        super_name_idx: u16,
        regs: &mut RegSlice,
        num_locals: crate::bytecode::Reg,
        code: &crate::bytecode::FnCode,
        call_site_pc: usize,
    ) -> Result<Value> {
        let callee = self.load_global_cached(code, super_name_idx)?;
        if let Some((function_val, receiver)) =
            self.try_load_super_method(&callee, desc.name_idx, code, call_site_pc)
            && let Some(pyrust_core::Opaque::UserFunction(function)) = function_val.as_opaque()
            && !matches!(function.kind, pyrust_core::UserFunctionKind::Builtin(_))
        {
            let function = Rc::clone(function);
            return self.call_resolved_super_method_vals(
                regs,
                num_locals,
                &function,
                function_val,
                receiver,
                desc.args_base,
                desc.nargs,
                code,
                call_site_pc,
            );
        }
        let cur_line = code.line_at(call_site_pc);
        if cur_line != 0 {
            self.cold
                .call_site_lines
                .push((regs.non_null_ptr().as_ptr(), cur_line));
        }
        if let Err(e) = self.check_super_attr_deleted_first_arg(&callee) {
            if cur_line != 0 {
                self.cold.call_site_lines.pop();
            }
            return Err(e);
        }
        let proxy_res = {
            let profile_disabled = self.vm_hooks_flags & VM_HOOK_PROFILE == 0;
            match Self::probe_builtin_vectorcall(code, call_site_pc, &callee, &[]) {
                BuiltinCallProbe::Vector(dispatch) if profile_disabled => dispatch(self, &[]),
                _ => self.call_function_expanded(callee, &[]),
            }
        };
        let proxy = match proxy_res {
            Ok(v) => v,
            Err(e) => {
                if cur_line != 0 {
                    self.cold.call_site_lines.pop();
                }
                return Err(e);
            }
        };
        let method_name = match code.names.get(desc.name_idx as usize) {
            Some(sym) => sym.as_str(),
            None => {
                if cur_line != 0 {
                    self.cold.call_site_lines.pop();
                }
                return Err(PyError::runtime(format!(
                    "bytecode error: name index {} out of range",
                    desc.name_idx
                )));
            }
        };
        let bound_method = match self.get_attr(&proxy, method_name) {
            Ok(v) => v,
            Err(e) => {
                if cur_line != 0 {
                    self.cold.call_site_lines.pop();
                }
                return Err(e);
            }
        };
        let args = match Self::read_call_method_args(regs, desc.args_base, desc.nargs, num_locals) {
            Ok(v) => v,
            Err(e) => {
                if cur_line != 0 {
                    self.cold.call_site_lines.pop();
                }
                return Err(e);
            }
        };
        let mut buf = std::mem::take(&mut self.call_arg_buf);
        buf.clear();
        buf.extend(
            args.into_iter()
                .map(|value| ExpandedCallArg { name: None, value }),
        );
        let result = self.call_function_expanded(bound_method, &buf);
        buf.clear();
        self.call_arg_buf = buf;
        if cur_line != 0 {
            self.cold.call_site_lines.pop();
        }
        result
    }

    /// Resolved form of `Insn::CallSuperMethod` for a callee the VM could not
    /// trampoline (a `try` around the call site, a `*args` method, a
    /// generator, an active hook, ...): `function(receiver, *args)` through the
    /// canonical binder, the call a bound method makes.
    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    pub(super) fn call_resolved_super_method(
        &mut self,
        regs: &RegSlice,
        num_locals: crate::bytecode::Reg,
        function: &Rc<UserFunction>,
        func: crate::bytecode::Reg,
        recv: crate::bytecode::Reg,
        args_base: crate::bytecode::Reg,
        nargs: u8,
        code: &crate::bytecode::FnCode,
        call_site_pc: usize,
    ) -> Result<Value> {
        let unbound = regs[func as usize].clone();
        let receiver = regs[recv as usize].clone();
        self.call_resolved_super_method_vals(
            regs,
            num_locals,
            function,
            unbound,
            receiver,
            args_base,
            nargs,
            code,
            call_site_pc,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn call_resolved_super_method_vals(
        &mut self,
        regs: &RegSlice,
        num_locals: crate::bytecode::Reg,
        function: &Rc<UserFunction>,
        unbound: Value,
        receiver: Value,
        args_base: crate::bytecode::Reg,
        nargs: u8,
        code: &crate::bytecode::FnCode,
        call_site_pc: usize,
    ) -> Result<Value> {
        let args = Self::read_call_method_args(regs, args_base, nargs, num_locals)?;
        // Publish the call-site line for the callee's frame introspection, as
        // the generic method call does.
        let cur_line = code.line_at(call_site_pc);
        if cur_line != 0 {
            self.cold
                .call_site_lines
                .push((regs.non_null_ptr().as_ptr(), cur_line));
        }
        let result = if Self::is_varargs_positional_callee(function) {
            self.call_varargs_positional(function, Some(&receiver), &args)
        } else {
            let mut buf = std::mem::take(&mut self.call_arg_buf);
            buf.clear();
            buf.extend(
                args.into_iter()
                    .map(|value| ExpandedCallArg { name: None, value }),
            );
            let result = invoke_class_method(self, unbound, receiver, &buf);
            buf.clear();
            self.call_arg_buf = buf;
            result
        };
        if cur_line != 0 {
            self.cold.call_site_lines.pop();
        }
        result
    }
}
