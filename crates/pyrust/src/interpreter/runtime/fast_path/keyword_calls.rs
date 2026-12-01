/// A keyword-call callee's plain Python function and, for a bound method, its
/// receiver (#3591).
pub(super) type KwCallUserTarget<'a> = (
    &'a Rc<pyrust_core::UserFunction>,
    Option<&'a Rc<std::cell::RefCell<pyrust_core::PyInstance>>>,
);

/// The plain Python function behind a keyword-call callee (#3591): a `Regular`
/// `UserFunction`, or a bound method of one (with its receiver). Any other
/// callee takes the general binder.
#[inline(always)]
pub(super) fn kw_call_user_target(callee: &Value) -> Option<KwCallUserTarget<'_>> {
    match callee.kind() {
        ValueKind::UserFunction(f) if matches!(f.kind, pyrust_core::UserFunctionKind::Regular) => {
            Some((f, None))
        }
        ValueKind::BoundMethod { function, receiver }
            if matches!(function.kind, pyrust_core::UserFunctionKind::Regular) =>
        {
            Some((function, Some(receiver)))
        }
        _ => None,
    }
}

impl Interpreter {
    /// Full body of `Insn::CallKw` (issue #2382) when the VM trampoline did not
    /// take the call (#3591).  The args occupy `R[func+1 .. func+1+total]`; the
    /// trailing `nkw` of them are keyword args whose names are the const-pool
    /// tuple `consts[kwnames_idx]`.  Returns the call result (the dispatch arm
    /// writes it back to `R[func]`).
    ///
    /// A plain `UserFunction` callee, or a bound method of one, goes through
    /// the per-call-site keyword plan ([`Self::call_kw_plan_native`]).  Every
    /// other callee, and a site whose plan does not apply, takes the general
    /// binder (`call_function_expanded`), which owns every CPython-parity
    /// diagnostic.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn exec_call_kw(
        &mut self,
        regs: &RegSlice,
        code: &crate::bytecode::FnCode,
        pc: usize,
        func: crate::bytecode::Reg,
        total: u8,
        nkw: u8,
        kwnames_idx: u16,
        num_locals: crate::bytecode::Reg,
    ) -> Result<Value> {
        let total = total as u32;
        let nkw = nkw as usize;
        let npos = total as usize - nkw;
        let func_val = vm_read(regs, func, num_locals)?;

        // #2395: bypass the kw-call cache when `__defaults__` /
        // `__kwdefaults__` has been overridden; the plan was built against the
        // compile-time defaults.
        if let Some((f, recv)) = kw_call_user_target(&func_val)
            && f.defaults_override.borrow().is_none()
            && let Some(res) = self.call_kw_plan_native(
                f,
                recv.map(|r| Value::py_instance(Rc::clone(r))),
                regs,
                func + 1,
                npos,
                kwnames_idx,
                num_locals,
                code,
                pc - 1,
            )
        {
            return res;
        }

        // `dict(a=..., b=...)` / `dict(exact_dict, a=...)` on the canonical
        // builtin `dict` (#3636): built straight from the caller's registers.
        if npos <= 1
            && let ValueKind::PyClass(class) = func_val.kind()
            && self.vm_hooks_flags & VM_HOOK_PROFILE == 0
            && class.borrow().canonical_tag == Some(pyrust_core::CanonicalClassTag::Dict)
            && let Some(res) =
                Self::construct_dict_kw(regs, func + 1, npos, kwnames_idx, num_locals, code)
        {
            return res;
        }

        // `Cls(a=..., b=...)` on a plain class (#3592): the site's
        // construction plan, as a positional `Insn::Call` site has.  A
        // profiler observes the generic class call.
        if let ValueKind::PyClass(class) = func_val.kind()
            && self.vm_hooks_flags & VM_HOOK_PROFILE == 0
            && let Some(plan) = self.keyword_class_site_plan(code, pc - 1, &func_val, class)
            && let Some(res) = self.construct_plain_class_kw(
                class,
                &plan,
                regs,
                func + 1,
                npos,
                kwnames_idx,
                num_locals,
                code,
                pc - 1,
            )
        {
            return res;
        }

        // Slow path: build an `ExpandedCallArg` buffer (positionals, then named
        // keyword args) and dispatch through the general call machinery, which
        // owns CPython-parity argument binding + diagnostics for every callee.
        let kwnames = match code
            .consts
            .get(kwnames_idx as usize)
            .and_then(|c| c.as_tuple())
        {
            Some(t) => t.to_vec(),
            None => {
                return Err(PyError::runtime(
                    "bytecode error: CallKw kwnames is not a tuple".to_string(),
                ));
            }
        };
        let mut buf = std::mem::take(&mut self.call_arg_buf);
        buf.clear();
        for i in 0..npos as u32 {
            buf.push(ExpandedCallArg {
                name: None,
                value: vm_read(regs, func + 1 + i, num_locals)?,
            });
        }
        for (i, name_val) in kwnames.iter().enumerate() {
            let name = name_val
                .as_str()
                .ok_or_else(|| {
                    PyError::runtime("bytecode error: CallKw kwname is not a str".to_string())
                })?
                .to_string();
            let value = vm_read(regs, func + 1 + npos as u32 + i as u32, num_locals)?;
            buf.push(ExpandedCallArg {
                name: Some(name),
                value,
            });
        }
        Self::publish_frame_line_for_builtin(&func_val, code, pc - 1);
        let cur_line = if !matches!(func_val.kind(), ValueKind::BuiltinFunction(_)) {
            code.line_at(pc - 1)
        } else {
            0
        };
        let pushed_line = cur_line != 0;
        if pushed_line {
            self.cold
                .call_site_lines
                .push((regs.non_null_ptr().as_ptr(), cur_line));
        }
        let call_result = self.call_function_expanded(func_val, &buf);
        if pushed_line {
            self.cold.call_site_lines.pop();
        }
        buf.clear();
        self.call_arg_buf = buf;
        call_result
    }

    /// Keyword construction of the canonical builtin `dict` (#3636):
    /// `dict(k=v, ...)`, or `dict(exact_dict, k=v, ...)`.
    ///
    /// The keyword values sit in `regs[args_base + npos_args..]`, named by the
    /// const-pool tuple `consts[kwnames_idx]`.  The result is built directly in
    /// a recycled presized body, with no intermediate argument buffer, kwargs
    /// map or class-call dispatch.  For one positional the source's entries
    /// are copied first and the keywords then overwrite them, as CPython's
    /// `dict_update_arg` followed by the keyword merge does.  Returns `None`,
    /// having done nothing observable, when the positional is anything but an
    /// exact `dict` (mappings, iterables, subclasses, errors): the generic
    /// construction owns those.
    fn construct_dict_kw(
        regs: &RegSlice,
        args_base: crate::bytecode::Reg,
        npos_args: usize,
        kwnames_idx: u16,
        num_locals: crate::bytecode::Reg,
        code: &crate::bytecode::FnCode,
    ) -> Option<Result<Value>> {
        let kwnames = code
            .consts
            .get(kwnames_idx as usize)
            .and_then(|c| c.as_tuple())?;
        if !kwnames.iter().all(Value::is_str) {
            return None;
        }
        let kw_base = args_base + npos_args as u32;
        if npos_args == 0 {
            return Some(Value::dict_presized_with(kwnames.len(), true, |dict| {
                for (i, name) in kwnames.iter().enumerate() {
                    let value = vm_read(regs, kw_base + i as u32, num_locals)?;
                    dict.insert(PyKey::Str(name.clone()), value);
                }
                Ok(())
            }));
        }
        let source = match vm_read(regs, args_base, num_locals) {
            Ok(source) => source,
            Err(e) => return Some(Err(e)),
        };
        let ValueKind::Dict(entries) = source.kind() else {
            return None;
        };
        Some(Value::dict_presized_with(
            entries.len() + kwnames.len(),
            true,
            |dict| {
                *dict = entries.clone();
                for (i, name) in kwnames.iter().enumerate() {
                    let value = vm_read(regs, kw_base + i as u32, num_locals)?;
                    dict.insert(PyKey::Str(name.clone()), value);
                }
                Ok(())
            },
        ))
    }

    /// Keyword construction `Cls(*pos, **kw)` through the call site's
    /// current [`super::calls::PlainClassPlan`] (#3592), when the VM
    /// trampoline did not take it: the native counterpart of
    /// `construct_plain_class` for `Insn::CallKw`.
    ///
    /// The `npos_args` positionals sit in `regs[args_base..]`, followed by
    /// the keyword values named by `consts[kwnames_idx]`.  A native
    /// `__init__` (a generated `@dataclass` one) runs through its
    /// [`super::NativeInitPlan`]'s keyword entry; a Python `__init__` binds
    /// the new instance plus the arguments through the site's keyword plan
    /// ([`Self::call_kw_plan_native`]), or through the general binder (which
    /// owns every diagnostic) when that plan does not apply.  Returns `None`,
    /// having done nothing, for a plan whose construction rejects keyword
    /// arguments (allocation only, a base-layout exception): the generic
    /// path raises that error.
    #[allow(clippy::too_many_arguments)]
    fn construct_plain_class_kw(
        &mut self,
        class: &Rc<std::cell::RefCell<pyrust_core::PyClass>>,
        plan: &super::calls::PlainClassPlan,
        regs: &RegSlice,
        args_base: crate::bytecode::Reg,
        npos_args: usize,
        kwnames_idx: u16,
        num_locals: crate::bytecode::Reg,
        code: &crate::bytecode::FnCode,
        site_pc: usize,
    ) -> Option<Result<Value>> {
        if plan.is_allocation_only() || plan.is_base_layout_exception() {
            return None;
        }
        let kwnames = code
            .consts
            .get(kwnames_idx as usize)
            .and_then(|c| c.as_tuple())?;
        let total = npos_args + kwnames.len();
        let cur_line = code.line_at(site_pc);
        if let Some((native, function)) = plan.native_init() {
            let mut values: smallvec::SmallVec<[Value; 8]> = smallvec::SmallVec::new();
            for i in 0..total as u32 {
                match vm_read(regs, args_base + i, num_locals) {
                    Ok(v) => values.push(v),
                    Err(e) => return Some(Err(e)),
                }
            }
            let instance = self.allocate_plain_instance(class, plan);
            if cur_line != 0 {
                self.cold
                    .call_site_lines
                    .push((regs.non_null_ptr().as_ptr(), cur_line));
            }
            let res = native.run_keywords(
                self,
                &function,
                &instance,
                &values[..npos_args],
                kwnames,
                &values[npos_args..],
            );
            if cur_line != 0 {
                self.cold.call_site_lines.pop();
            }
            return Some(res.map(|()| instance));
        }
        let function = plan.python_init()?;
        let instance = self.allocate_plain_instance(class, plan);
        let planned = if function.defaults_override.borrow().is_none() {
            self.call_kw_plan_native(
                &function,
                Some(instance.clone()),
                regs,
                args_base,
                npos_args,
                kwnames_idx,
                num_locals,
                code,
                site_pc,
            )
        } else {
            None
        };
        let result = match planned {
            Some(result) => result,
            None => {
                let mut values: smallvec::SmallVec<[Value; 8]> = smallvec::SmallVec::new();
                for i in 0..total as u32 {
                    match vm_read(regs, args_base + i, num_locals) {
                        Ok(v) => values.push(v),
                        Err(e) => return Some(Err(e)),
                    }
                }
                let args = super::calls::expanded_keyword_args(
                    &values[..npos_args],
                    kwnames,
                    &values[npos_args..],
                );
                if cur_line != 0 {
                    self.cold
                        .call_site_lines
                        .push((regs.non_null_ptr().as_ptr(), cur_line));
                }
                let result = self.call_user_function_expanded(
                    function,
                    &args,
                    std::slice::from_ref(&instance),
                );
                if cur_line != 0 {
                    self.cold.call_site_lines.pop();
                }
                result
            }
        };
        Some(match result {
            Ok(result) if result.is_none() => Ok(instance),
            Ok(result) => Err(pyrust_core::type_err!(&format!(
                "__init__() should return None, not '{}'",
                pyrust_core::builtin_type_name(&result),
            ))),
            Err(e) => Err(e),
        })
    }

    /// Native keyword call through the site's keyword plan
    /// ([`KwCallCacheEntry::Simple`], #2382 / #3591), shared by `Insn::CallKw`
    /// and `Insn::CallMethodKw`.
    ///
    /// `f` is a plain `Regular` function with no `__defaults__` override,
    /// called with `recv` (a bound method's receiver, bound to param 0), the
    /// `npos_args` positionals in `regs[args_base..]`, and the keyword values
    /// right after them, named by `consts[kwnames_idx]`.
    ///
    /// A plan matching `f`'s prototype (`param_binds` identity) and the
    /// effective positional count binds in place under the cache's short
    /// borrow, with nothing cloned, and then runs the frame natively. An empty
    /// site is filled once: a simple shape records its plan, anything else pins
    /// `Fallback`. Returns `None` when the plan does not apply (pinned
    /// `Fallback`, or a different callee prototype or shape), so the caller
    /// takes the general binder.
    #[allow(clippy::too_many_arguments)]
    fn call_kw_plan_native(
        &mut self,
        f: &Rc<pyrust_core::UserFunction>,
        recv: Option<Value>,
        regs: &RegSlice,
        args_base: crate::bytecode::Reg,
        npos_args: usize,
        kwnames_idx: u16,
        num_locals: crate::bytecode::Reg,
        code: &crate::bytecode::FnCode,
        site_pc: usize,
    ) -> Option<Result<Value>> {
        use crate::bytecode::KwCallCacheEntry;
        let eff_npos = npos_args + usize::from(recv.is_some());
        let pbptr = Rc::as_ptr(&f.param_binds);
        let plan_matches = |plan: &crate::bytecode::KwCallSimpleCache| {
            plan.param_binds_ptr.as_ptr() == pbptr && plan.npos as usize == eff_npos
        };
        let site_state = match code.kwcall_cache.borrow().get(site_pc) {
            Some(KwCallCacheEntry::Simple(plan)) => Some(plan_matches(plan)),
            Some(_) => Some(false),
            None => None,
        };
        match site_state {
            Some(true) => {}
            // Pinned `Fallback`, a trampoline-only `Variadic` plan, or
            // polymorphic on the callee prototype.
            Some(false) => return None,
            None => {
                let Some(kwnames) = code
                    .consts
                    .get(kwnames_idx as usize)
                    .and_then(|c| c.as_tuple())
                else {
                    return Some(Err(PyError::runtime(
                        "bytecode error: CallKw kwnames is not a tuple".to_string(),
                    )));
                };
                // A `*args` / `**kwargs` callee records a trampoline-only
                // plan (#3637); this call and any the trampoline declines
                // take the general binder, as a `Fallback` site does.
                let entry = match Self::kwcall_simple_plan(f, eff_npos, kwnames) {
                    Some(plan) => KwCallCacheEntry::Simple(Box::new(plan)),
                    None => match Self::kwcall_variadic_plan(f, eff_npos, kwnames) {
                        Some(plan) => KwCallCacheEntry::Variadic(Box::new(plan)),
                        None => KwCallCacheEntry::Fallback,
                    },
                };
                let simple = matches!(entry, KwCallCacheEntry::Simple(_));
                code.kwcall_cache.borrow_mut().insert(site_pc, entry);
                if !simple {
                    return None;
                }
            }
        }
        let Some(callee_code) = self.get_or_compile_bytecode(f) else {
            return Some(Err(PyError::runtime(format!(
                "no bytecode for '{}'",
                f.name
            ))));
        };
        let bound = {
            let cache = code.kwcall_cache.borrow();
            let Some(KwCallCacheEntry::Simple(plan)) = cache.get(site_pc) else {
                unreachable!("keyword plan vanished while binding");
            };
            Self::bind_user_function_kw_plan(
                f,
                &callee_code,
                recv,
                regs,
                args_base,
                npos_args,
                num_locals,
                plan,
            )
        };
        let (mut frame_regs, mut cells) = match bound {
            Ok(frame) => frame,
            Err(e) => return Some(Err(e)),
        };
        let cur_line = code.line_at(site_pc);
        if cur_line != 0 {
            self.cold
                .call_site_lines
                .push((regs.non_null_ptr().as_ptr(), cur_line));
        }
        let res = self.run_kw_plan_frame(f, &callee_code, &mut frame_regs, &mut cells);
        if cur_line != 0 {
            self.cold.call_site_lines.pop();
        }
        Some(res)
    }

    /// Full body of `Insn::CallMethodKw` (issue #2392) when the VM trampoline
    /// did not take the call (#3591) — a keyword method call
    /// `R[obj].name(<pos…>, k=v…)` with no splats.  The receiver is in `R[obj]`;
    /// the `total` argument values live in `R[args_base .. args_base+total]`, the
    /// trailing `nkw` of them being keyword args named by `consts[kwnames_idx]`.
    /// Returns the call result (the dispatch arm writes it back to `R[dst]`).
    ///
    /// Fast path: `resolved` is the monomorphic inline-cache hit for a plain
    /// `Regular` `UserFunction` method and its receiver (the same resolution
    /// `Insn::CallMethod` uses), which the caller already looked up.  The
    /// receiver binds to parameter 0 (so the effective positional count is
    /// `1 + (total - nkw)`), and the call goes through the site's keyword plan
    /// ([`Self::call_kw_plan_native`]) — no dict/list build, no name scan.  The
    /// cache key is `param_binds` identity (shared by every closure from one
    /// `def`), exactly as for plain `Insn::CallKw`.
    ///
    /// Slow path: a cache miss (first call at the site, polymorphic receiver
    /// class, shadowed attribute, builtin/backing method, or a structurally
    /// non-simple binding shape) materialises the positional + keyword arguments
    /// and dispatches through `dispatch_method_with_args`, which shares the
    /// general method-call machinery (and its CPython-parity diagnostics) with
    /// `Insn::CallMethodExpanded`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn exec_call_method_kw(
        &mut self,
        regs: &mut RegSlice,
        num_locals: crate::bytecode::Reg,
        obj: crate::bytecode::Reg,
        name_idx: u16,
        args_base: crate::bytecode::Reg,
        total: u8,
        nkw: u8,
        kwnames_idx: u16,
        resolved: Option<(
            Rc<pyrust_core::UserFunction>,
            Rc<std::cell::RefCell<pyrust_core::PyInstance>>,
        )>,
        code: &crate::bytecode::FnCode,
        call_site_pc: usize,
    ) -> Result<Value> {
        let total = total as u32;
        let nkw = nkw as usize;
        let npos_args = total as usize - nkw;

        // #2395: bypass the kw-call cache when `__defaults__` has been overridden.
        if let Some((f, recv_rc)) = resolved
            && f.defaults_override.borrow().is_none()
            && let Some(res) = self.call_kw_plan_native(
                &f,
                Some(Value::py_instance(recv_rc)),
                regs,
                args_base,
                npos_args,
                kwnames_idx,
                num_locals,
                code,
                call_site_pc,
            )
        {
            return res;
        }

        // Slow path: materialise the positionals and keyword map, then dispatch
        // through the shared method-call tail (which fills the inline method
        // cache on the way and owns every CPython-parity diagnostic).
        // Own the method name: `dispatch_method_with_args` borrows `&mut self`,
        // which would conflict with a `&str` still borrowing `code.names`.
        let method: String = code
            .names
            .get(name_idx as usize)
            .ok_or_else(|| {
                PyError::runtime(format!(
                    "bytecode error: name index {name_idx} out of range"
                ))
            })?
            .as_str()
            .to_string();
        let kwnames = match code
            .consts
            .get(kwnames_idx as usize)
            .and_then(|c| c.as_tuple())
        {
            Some(t) => t.to_vec(),
            None => {
                return Err(PyError::runtime(
                    "bytecode error: CallMethodKw kwnames is not a tuple".to_string(),
                ));
            }
        };
        let mut pos_items: Vec<Value> = Vec::with_capacity(npos_args);
        for i in 0..npos_args as u32 {
            pos_items.push(vm_read(regs, args_base + i, num_locals)?);
        }
        let mut kw_map = PyDict::default();
        for (i, name_val) in kwnames.iter().enumerate() {
            if name_val.as_str().is_none() {
                return Err(PyError::runtime(
                    "bytecode error: CallMethodKw kwname is not a str".to_string(),
                ));
            }
            let value = vm_read(regs, args_base + npos_args as u32 + i as u32, num_locals)?;
            kw_map.insert(PyKey::Str(name_val.clone()), value);
        }
        // Warm the inline method cache so the *next* call at this site can take
        // the fast bind via `resolve_method_cached` (mirrors `exec_call_method`'s
        // `update_call_method_cache`, which `dispatch_method_with_args` — shared
        // with `CallMethodExpanded` — does not do itself).
        let obj_val = vm_read(regs, obj, num_locals)?;
        self.update_call_method_cache(&obj_val, &method, code, call_site_pc);
        self.dispatch_method_with_args(
            regs,
            num_locals,
            obj,
            &method,
            pos_items,
            kw_map,
            ResolvedMethodCallShape::Fused,
            code,
            call_site_pc,
        )
    }
}
