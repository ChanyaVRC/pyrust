impl Interpreter {
    /// Fill or update the `CallMethod` inline cache after a slow-path dispatch.
    /// Mirrors the `GetAttr` cache policy: a different live class at this site
    /// goes `Megamorphic` (re-specialized after its cooldown), a dead cached
    /// class is refilled for the new one (#3674), a stale `ClassAttr` resets
    /// to `Empty` for a refill; an
    /// `Empty` slot caches the resolved unbound method when it is a cacheable
    /// Regular `UserFunction` / `BuiltinFunction`, or a native classmethod
    /// descriptor, approved by the attribute domain's typed cache plan.
    pub(super) fn update_call_method_cache(
        &mut self,
        obj_val: &Value,
        method: &str,
        code: &crate::bytecode::FnCode,
        call_site_pc: usize,
    ) {
        use crate::bytecode::{AttrCacheEntry, NativeClassMethodCacheEntry, is_attr_cache_site};

        // A deoptimized call site always uses generic lookup. In particular,
        // avoid re-running PyClass descriptor classification after an
        // ordinary Python classmethod/property has already been rejected.
        if code
            .attr_cache
            .borrow()
            .get(call_site_pc)
            .is_some_and(|entry| entry.tick_skip_refill(|| attr_cache_receiver_id(obj_val)))
        {
            return;
        }
        if let ValueKind::PyModule(module) = obj_val.kind()
            && matches!(
                code.insns.get(call_site_pc),
                Some(crate::bytecode::Insn::CallMethod { .. })
            )
        {
            self.update_module_call_method_cache(module, method, code, call_site_pc);
            return;
        }
        let plan = read_method_cache_plan(obj_val, method);
        let mut cache = code.attr_cache.borrow_mut();
        // A different class at a site whose cached class is dead is a phase
        // change, not polymorphism: that class can never be seen again.
        let deopt_or_refill =
            |class_ptr: &std::rc::Weak<std::cell::RefCell<pyrust_core::PyClass>>| {
                if class_ptr.strong_count() == 0 {
                    None
                } else {
                    Some(AttrCacheEntry::megamorphic())
                }
            };
        // An unpopulated site stays unallocated when the builtin method cache
        // takes it over below.
        let site_populated = !matches!(cache.get(call_site_pc), None | Some(AttrCacheEntry::Empty));
        let existing = match cache.get(call_site_pc) {
            Some(AttrCacheEntry::Uncacheable) => return,
            // Cooldown just ran out (`tick_skip_refill` above): re-specialize.
            Some(AttrCacheEntry::Megamorphic { .. }) => None,
            Some(AttrCacheEntry::ClassAttr(entry)) => {
                if let Some(inst_rc) = obj_val.as_py_instance_rc() {
                    let new_ptr = Rc::as_ptr(&inst_rc.borrow().class);
                    if new_ptr != entry.class_ptr.as_ptr() {
                        // Different class at this call site — go megamorphic.
                        deopt_or_refill(&entry.class_ptr)
                    } else {
                        // Same class but version changed (or instance shadow exists).
                        // Reset to Empty so the next slow-path execution refills
                        // with the current class version and updated method value.
                        Some(AttrCacheEntry::Empty)
                    }
                } else if matches!(obj_val.kind(), ValueKind::PyClass(_)) {
                    deopt_or_refill(&entry.class_ptr)
                } else {
                    return;
                }
            }
            Some(AttrCacheEntry::NativeClassMethod(entry)) => {
                if let ValueKind::PyClass(class) = obj_val.kind() {
                    if Rc::as_ptr(class) != entry.class_ptr.as_ptr() {
                        deopt_or_refill(&entry.class_ptr)
                    } else {
                        Some(AttrCacheEntry::Empty)
                    }
                } else if obj_val.as_py_instance_rc().is_some() {
                    deopt_or_refill(&entry.class_ptr)
                } else {
                    return;
                }
            }
            Some(AttrCacheEntry::ClassObjAttr(entry)) => {
                if let ValueKind::PyClass(class) = obj_val.kind() {
                    if Rc::as_ptr(class) != entry.class_ptr.as_ptr() {
                        deopt_or_refill(&entry.class_ptr)
                    } else {
                        let borrowed = class.borrow();
                        let current = pyrust_core::class_cache_stamp_matches(
                            borrowed.mutation_version.get(),
                            entry.class_version,
                            entry.epoch,
                        ) && crate::bytecode::class_metaclass_ptr(&borrowed)
                            == entry.metaclass_ptr
                            && entry.value.upgrade_user_function().is_some();
                        if current {
                            // A valid entry the trampoline declined (arity,
                            // hooks, `try` block): keep it rather than
                            // refilling on every slow-path call.
                            return;
                        }
                        Some(AttrCacheEntry::Empty)
                    }
                } else if obj_val.as_py_instance_rc().is_some() {
                    deopt_or_refill(&entry.class_ptr)
                } else {
                    return;
                }
            }
            Some(AttrCacheEntry::ModuleAttr(_)) => Some(AttrCacheEntry::megamorphic()),
            None | Some(AttrCacheEntry::Empty) => None,
            // InstanceAttr / SlotAttr / SetInstanceAttr / polymorphic data
            // entries are GetAttr / SetAttr-only (#1912 / #2207 / #1998 /
            // #3674).  A CallMethod site never produces them, but be
            // defensive: drop to Empty so the next pass refills.
            Some(
                AttrCacheEntry::InstanceAttr { .. }
                | AttrCacheEntry::SlotAttr(_)
                | AttrCacheEntry::SetInstanceAttr { .. }
                | AttrCacheEntry::SetSlotAttr(_)
                | AttrCacheEntry::PropertyGet(_)
                | AttrCacheEntry::NativePropertyGet(_)
                | AttrCacheEntry::TupleItem(_)
                | AttrCacheEntry::PolyAttr(_)
                | AttrCacheEntry::PolySetAttr(_),
            ) => Some(AttrCacheEntry::Empty),
        };
        let new_entry = match existing {
            Some(entry) => entry,
            None => match plan {
                ReadMethodCachePlan::ClassObjFunction(function) => {
                    let ValueKind::PyClass(class) = obj_val.kind() else {
                        return;
                    };
                    let Some((class_version, epoch)) =
                        pyrust_core::class_cache_stamp(class.borrow().mutation_version.get())
                    else {
                        return;
                    };
                    AttrCacheEntry::class_obj_attr(class, class_version, epoch, &function)
                }
                ReadMethodCachePlan::Class(unbound_value) => {
                    let Some(inst_rc) = obj_val.as_py_instance_rc() else {
                        return;
                    };
                    let inst = inst_rc.borrow();
                    let Some((class_version, epoch)) =
                        pyrust_core::class_cache_stamp(inst.class.borrow().mutation_version.get())
                    else {
                        return;
                    };
                    if Self::fill_builtin_native_method_cache(
                        &inst.class,
                        class_version,
                        epoch,
                        &unbound_value,
                        code,
                        call_site_pc,
                    ) {
                        // The dedicated `builtin_method_cache` now owns this
                        // site with identical class/version/epoch/shadow
                        // guards; leaving `attr_cache` empty lets the VM's
                        // `resolve_method_cached` trampoline check exit
                        // immediately without borrowing the receiver or
                        // upgrading a non-trampolinable `BuiltinFunction`.
                        if !site_populated {
                            return;
                        }
                        AttrCacheEntry::Empty
                    } else {
                        AttrCacheEntry::class_attr(
                            &inst.class,
                            class_version,
                            epoch,
                            &unbound_value,
                        )
                    }
                }
                ReadMethodCachePlan::NativeClassMethod(plan) => {
                    let ValueKind::PyClass(class) = obj_val.kind() else {
                        return;
                    };
                    let Some((class_version, epoch)) =
                        pyrust_core::class_cache_stamp(class.borrow().mutation_version.get())
                    else {
                        return;
                    };
                    AttrCacheEntry::NativeClassMethod(Box::new(NativeClassMethodCacheEntry {
                        class_ptr: Rc::downgrade(class),
                        class_version,
                        epoch,
                        plan,
                    }))
                }
                ReadMethodCachePlan::Uncacheable => {
                    if matches!(obj_val.kind(), ValueKind::PyClass(_)) {
                        AttrCacheEntry::megamorphic()
                    } else {
                        AttrCacheEntry::Uncacheable
                    }
                }
            },
        };
        cache.set_or_init(
            &code.insns,
            call_site_pc,
            is_attr_cache_site,
            || AttrCacheEntry::Empty,
            new_entry,
        );
    }
    /// Inline-cache fast path for `obj.method(...)` on a user-defined
    /// `PyInstance`, plus native classmethod calls on a `PyClass`. Returns
    /// `Ok(Some(result))` on a hit and `Ok(None)` on a miss so the caller takes
    /// generic `get_attr` + call dispatch. Instance entries validate shadowing;
    /// both shapes validate class identity, mutation version, and epoch.
    fn try_call_method_cached(
        &mut self,
        regs: &RegSlice,
        obj: crate::bytecode::Reg,
        method: &str,
        args: &[Value],
        code: &crate::bytecode::FnCode,
        call_site_pc: usize,
    ) -> Result<Option<Value>> {
        use crate::bytecode::AttrCacheEntry;

        // Resolve the cached method + receiver under a SHORT-LIVED borrow of
        // `code.attr_cache`, then DROP it before invoking anything.  The cache
        // borrow must not span `invoke_class_method` / a backing-primitive
        // dispatch: those run user code, and a recursive method (one whose
        // body executes on this same `code` object) re-enters `GetAttr` and
        // calls `code.attr_cache.borrow_mut()` in `fill_get_attr_cache`,
        // panicking with "RefCell already borrowed" if the outer borrow is
        // still alive.  The deeply recursive `_Matcher` methods of the former
        // pure-Python `re` engine made this re-entrant collision reachable
        // (issue #2625).
        enum CachedMethodResolution {
            Instance(Value, Rc<std::cell::RefCell<pyrust_core::PyInstance>>),
            NativeClassMethod(
                NativeClassMethodCachePlan,
                Rc<std::cell::RefCell<pyrust_core::PyClass>>,
            ),
            Miss,
        }
        let resolved = {
            let cache = code.attr_cache.borrow();
            match cache.get(call_site_pc) {
                Some(AttrCacheEntry::ClassAttr(entry)) => {
                    if let Some(inst_rc) = regs[obj as usize].as_py_instance_rc() {
                        let inst = inst_rc.borrow();
                        let hit = Rc::as_ptr(&inst.class) == entry.class_ptr.as_ptr()
                            && (inst.attrs.is_empty() || !inst.attrs.contains_key(method))
                            && pyrust_core::class_cache_stamp_matches(
                                inst.class.borrow().mutation_version.get(),
                                entry.class_version,
                                entry.epoch,
                            );
                        if hit {
                            match entry.value.upgrade() {
                                Some(unbound) => {
                                    let inst_rc_clone = Rc::clone(inst_rc);
                                    drop(inst);
                                    CachedMethodResolution::Instance(unbound, inst_rc_clone)
                                }
                                None => CachedMethodResolution::Miss,
                            }
                        } else {
                            CachedMethodResolution::Miss
                        }
                    } else {
                        CachedMethodResolution::Miss
                    }
                }
                Some(AttrCacheEntry::NativeClassMethod(entry)) => {
                    if let Some(pyrust_core::Opaque::PyClass(class)) =
                        regs[obj as usize].as_some().and_then(Value::as_opaque)
                        && Rc::as_ptr(class) == entry.class_ptr.as_ptr()
                        && pyrust_core::class_cache_stamp_matches(
                            class.borrow().mutation_version.get(),
                            entry.class_version,
                            entry.epoch,
                        )
                    {
                        CachedMethodResolution::NativeClassMethod(
                            entry.plan.clone(),
                            Rc::clone(class),
                        )
                    } else {
                        CachedMethodResolution::Miss
                    }
                }
                _ => CachedMethodResolution::Miss,
            }
            // `cache` borrow dropped here at end of block scope.
        };
        let (unbound, inst_rc_clone) = match resolved {
            CachedMethodResolution::NativeClassMethod(plan, class) => {
                let Some(result) = self.try_call_cached_native_class_method(&plan, &class, args)
                else {
                    return Ok(None);
                };
                return result.map(Some);
            }
            CachedMethodResolution::Instance(unbound, instance) => (unbound, instance),
            CachedMethodResolution::Miss => return Ok(None),
        };
        // Plain Python `*args`-only method (#3422): `invoke_class_method` would
        // reach the same positional binder through the `ExpandedCallArg` buffer
        // and `call_user_function_expanded`; bind `args` (this opcode's owned
        // argument buffer) directly instead.
        if let ValueKind::UserFunction(f) = unbound.kind()
            && f.kind == pyrust_core::UserFunctionKind::Regular
            && Self::is_varargs_positional_callee(f)
        {
            let f = Rc::clone(f);
            let inst_val = Value::py_instance(inst_rc_clone);
            return self
                .call_varargs_positional(&f, Some(&inst_val), args)
                .map(Some);
        }
        // Exact builtin sentinel decoding and backing-storage selection belong
        // to `builtin_methods`; this cache layer delegates through Values and
        // remains independent of concrete Python method names.
        Self::publish_frame_line_for_builtin(&unbound, code, call_site_pc);
        if let Some(result) =
            self.try_dispatch_cached_builtin_method(&unbound, &inst_rc_clone, args)
        {
            return result.map(Some);
        }
        let inst_val = Value::py_instance(inst_rc_clone);
        let mut buf = std::mem::take(&mut self.call_arg_buf);
        buf.clear();
        for arg in args.iter() {
            buf.push(ExpandedCallArg {
                name: None,
                value: arg.clone(),
            });
        }
        let r = invoke_class_method(self, unbound, inst_val, &buf);
        buf.clear();
        self.call_arg_buf = buf;
        Ok(Some(r?))
    }

    /// Trampoline-resolution fast path for `Base.f(o, x)` (#3568, #4200, #4228):
    /// a pre-matched class-object receiver whose call site holds a valid
    /// `ClassObjAttr` entry resolving to a `Regular` Python function with no
    /// `self_bind`.
    #[inline(always)]
    pub(super) fn resolve_class_function_cached_class(
        &self,
        class: &Rc<std::cell::RefCell<pyrust_core::PyClass>>,
        code: &crate::bytecode::FnCode,
        call_site_pc: usize,
    ) -> Option<Rc<UserFunction>> {
        use crate::bytecode::AttrCacheEntry;
        let cache = code.attr_cache.borrow();
        let Some(AttrCacheEntry::ClassObjAttr(entry)) = cache.get(call_site_pc) else {
            return None;
        };
        if Rc::as_ptr(class) != entry.class_ptr.as_ptr()
            || entry.epoch == u64::MAX
            || pyrust_core::class_epoch() != entry.epoch
        {
            return None;
        }
        let tramp_func = entry.tramp_func.as_ref()?;
        let valid = {
            let borrowed = class.borrow();
            entry.class_version != u64::MAX
                && borrowed.mutation_version.get() == entry.class_version
                && crate::bytecode::class_metaclass_ptr(&borrowed) == entry.metaclass_ptr
        };
        if !valid {
            return None;
        }
        tramp_func.upgrade()
    }

    /// Borrowed-instance core for `resolve_method_cached` /
    /// `resolve_or_exec_instance_call_method` (#4200): validates `ClassAttr`
    /// without cloning `Rc<RefCell<PyInstance>>` and short-circuits
    /// `same_class` and `inst.attrs.is_empty()` before consulting `code.names`.
    #[inline]
    fn resolve_method_fn_cached_borrowed(
        inst: &pyrust_core::PyInstance,
        name_idx: u16,
        code: &crate::bytecode::FnCode,
        call_site_pc: usize,
    ) -> Option<Rc<UserFunction>> {
        use crate::bytecode::AttrCacheEntry;
        let cache = code.attr_cache.borrow();
        let Some(AttrCacheEntry::ClassAttr(entry)) = cache.get(call_site_pc) else {
            return None;
        };
        if Rc::as_ptr(&inst.class) != entry.class_ptr.as_ptr() {
            return None;
        }
        let no_shadow = inst.attrs.is_empty()
            || code
                .names
                .get(name_idx as usize)
                .is_some_and(|method| !inst.attrs.contains_key(method.as_str()));
        if !no_shadow
            || !pyrust_core::class_cache_stamp_matches(
                inst.class.borrow().mutation_version.get(),
                entry.class_version,
                entry.epoch,
            )
        {
            return None;
        }
        // Upgrade directly to the function backing after all guards pass.
        // Constructing a temporary Value here would allocate an OpaqueSlot on
        // every trampolined method call only to extract this same Rc again.
        let f = entry.value.upgrade_user_function()?;
        // Only Regular user methods are trampolinable; BuiltinFunction methods
        // (list.append / backing-primitive routes) need the native path.
        matches!(f.kind, pyrust_core::UserFunctionKind::Regular).then_some(f)
    }

    /// Single-borrow `PyInstance` fast lane for `Insn::CallMethod` (#4200):
    ///
    /// - For native inline-ops instances (`collections.deque`, `io.StringIO`,
    ///   `io.BytesIO`, …) with no frame hooks active, probes
    ///   `code.builtin_method_cache` directly under the single `inst_rc`
    ///   borrow — skipping the wasted `code.attr_cache` probe and executing
    ///   `deque.{append,appendleft,pop,popleft}` under that same `inst_rc`
    ///   borrow (dropping any evicted element only after releasing both
    ///   borrows).
    /// - For ordinary Python instances, resolves `ClassAttr` directly under
    ///   that same `inst_rc` borrow and returns `TrampMethod(f)` with zero
    ///   `Rc::clone(inst_rc)` + `drop`.
    #[inline]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn resolve_or_exec_instance_call_method(
        &mut self,
        regs: &RegSlice,
        num_locals: crate::bytecode::Reg,
        obj: crate::bytecode::Reg,
        inst_rc: &Rc<std::cell::RefCell<pyrust_core::PyInstance>>,
        name_idx: u16,
        args_base: crate::bytecode::Reg,
        nargs: u8,
        code: &crate::bytecode::FnCode,
        call_site_pc: usize,
    ) -> Result<InstanceCallMethodFast> {
        let Ok(inst) = inst_rc.try_borrow() else {
            return Ok(InstanceCallMethodFast::Fallback);
        };
        if inst.attrs.native_state_inline_ops().is_some()
            && self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS == 0
        {
            let (probe, deferred_drop) = Self::probe_and_exec_inline_ops_native_method_borrowed(
                &inst,
                regs,
                name_idx,
                args_base,
                nargs,
                code,
                call_site_pc,
            );
            drop(inst);
            drop(deferred_drop);
            return match probe {
                InlineOpsNativeProbe::Done(result) => Ok(InstanceCallMethodFast::Done(result?)),
                InlineOpsNativeProbe::NativeHit(handle) => self
                    .exec_validated_native_method_hit(
                        regs,
                        num_locals,
                        obj,
                        args_base,
                        nargs,
                        handle,
                        code,
                        call_site_pc,
                    )
                    .map(InstanceCallMethodFast::Done),
                InlineOpsNativeProbe::Miss => Ok(inst_rc
                    .try_borrow()
                    .ok()
                    .and_then(|inst| {
                        Self::resolve_method_fn_cached_borrowed(&inst, name_idx, code, call_site_pc)
                    })
                    .map_or(
                        InstanceCallMethodFast::Fallback,
                        InstanceCallMethodFast::TrampMethod,
                    )),
            };
        }
        Ok(
            Self::resolve_method_fn_cached_borrowed(&inst, name_idx, code, call_site_pc).map_or(
                InstanceCallMethodFast::Fallback,
                InstanceCallMethodFast::TrampMethod,
            ),
        )
    }

    /// Trampoline-resolution fast path for `o.m(...)` (#2345), kept for
    /// `CallMethodKw` (`vm_tramp_try_kw_plan` needs the receiver `Rc`).
    #[inline]
    pub(super) fn resolve_method_cached(
        &self,
        regs: &RegSlice,
        obj: crate::bytecode::Reg,
        method: &str,
        code: &crate::bytecode::FnCode,
        call_site_pc: usize,
    ) -> Option<(
        Rc<UserFunction>,
        Rc<std::cell::RefCell<pyrust_core::PyInstance>>,
    )> {
        use crate::bytecode::AttrCacheEntry;
        // Tag-only instance check before borrowing `attr_cache` (#3921):
        // non-instance receivers (`list`/`dict`/`str`/`set`/primitives)
        // never hit a `ClassAttr` entry, so exit before touching the cache.
        let inst_rc = regs[obj as usize].as_some()?.as_py_instance_rc()?;
        let cache = code.attr_cache.borrow();
        let Some(AttrCacheEntry::ClassAttr(entry)) = cache.get(call_site_pc) else {
            return None;
        };
        let hit = {
            let inst = inst_rc.borrow();
            Rc::as_ptr(&inst.class) == entry.class_ptr.as_ptr()
                && (inst.attrs.is_empty() || !inst.attrs.contains_key(method))
                && pyrust_core::class_cache_stamp_matches(
                    inst.class.borrow().mutation_version.get(),
                    entry.class_version,
                    entry.epoch,
                )
        };
        if !hit {
            return None;
        }
        let f = entry.value.upgrade_user_function()?;
        if !matches!(f.kind, pyrust_core::UserFunctionKind::Regular) {
            return None;
        }
        Some((f, Rc::clone(inst_rc)))
    }

    /// Resolved form of `Insn::LoadSpecialForWith` (#4033): the plain Python
    /// function a `with` statement's `__enter__` / `__exit__` load would bind
    /// to `R[obj]`.
    ///
    /// The guards are exactly the `GetAttr` `ClassAttr` hit's (a user instance
    /// of the cached class, class stamp unchanged, no instance-dict shadow of
    /// the name), and the hit is taken only where that path would bind a
    /// `Regular` function into a bound method. Returns the cached function
    /// value itself (no allocation). `None` leaves the caller on the generic
    /// `GetAttrForWith` path with nothing observed or mutated.
    #[inline]
    pub(super) fn resolve_special_method_cached(
        regs: &RegSlice,
        obj: crate::bytecode::Reg,
        name_idx: u16,
        code: &crate::bytecode::FnCode,
        site_pc: usize,
    ) -> Option<Value> {
        use crate::bytecode::AttrCacheEntry;
        let inst_rc = regs[obj as usize].as_some()?.as_py_instance_rc()?;
        let cache = code.attr_cache.borrow();
        let Some(AttrCacheEntry::ClassAttr(entry)) = cache.get(site_pc) else {
            return None;
        };
        let hit = {
            let inst = inst_rc.borrow();
            Rc::as_ptr(&inst.class) == entry.class_ptr.as_ptr()
                && (inst.attrs.is_empty()
                    || code
                        .names
                        .get(name_idx as usize)
                        .is_some_and(|name| !inst.attrs.contains_key(name.as_str())))
                && pyrust_core::class_cache_stamp_matches(
                    inst.class.borrow().mutation_version.get(),
                    entry.class_version,
                    entry.epoch,
                )
        };
        if !hit {
            return None;
        }
        let function = entry.value.upgrade()?;
        let regular = matches!(
            function.as_opaque(),
            Some(pyrust_core::Opaque::UserFunction(f))
                if matches!(f.kind, pyrust_core::UserFunctionKind::Regular)
        );
        regular.then_some(function)
    }

    /// The function a resolved `Insn::LoadSpecialForWith` left in `R[method]`
    /// (its receiver is `R[func]`), or `None` for the generic form, whose
    /// `R[method]` is `None`.
    #[inline(always)]
    pub(super) fn resolved_special_method(
        regs: &RegSlice,
        method: crate::bytecode::Reg,
    ) -> Option<Rc<UserFunction>> {
        match regs[method as usize].as_some()?.as_opaque()? {
            pyrust_core::Opaque::UserFunction(function)
                if !matches!(function.kind, pyrust_core::UserFunctionKind::Builtin(_)) =>
            {
                Some(Rc::clone(function))
            }
            _ => None,
        }
    }
}

/// Outcome of probing and executing a cached native-module `Insn::CallMethod`
/// site (#4107).
pub(super) enum ModuleCallMethodOutcome {
    /// Call completed natively; store the result in `regs[dst]`.
    Done(Value),
    /// Resolved to a regular `UserFunction` eligible for the VM trampoline.
    TrampUserFn(Rc<UserFunction>),
    /// Resolved to a current `PlainClassPlan` with a trampolinable Python
    /// `__init__`.
    TrampPlainClass {
        class: Rc<std::cell::RefCell<pyrust_core::PyClass>>,
        plan: Rc<super::calls::PlainClassPlan>,
    },
    /// Cache miss, hooks armed, stale/polymorphic entry, or ineligible
    /// receiver: fall through to `exec_call_method`.
    Miss,
}

/// Outcome of the `PyInstance` fast lane in `Insn::CallMethod` (#4200).
pub(super) enum InstanceCallMethodFast {
    /// Resolved to a trampolinable Regular `UserFunction` (`ClassAttr` hit).
    TrampMethod(Rc<UserFunction>),
    /// Completed directly via a single-borrow native inline-ops dispatch.
    Done(Value),
    /// Fall back to `exec_call_method`.
    Fallback,
}

enum InlineOpsNativeProbe {
    Done(Result<Value>),
    NativeHit(crate::interpreter::DirectNativeMethod),
    Miss,
}

impl Interpreter {
    /// Out-of-line single-borrow probe + direct execution for an already-borrowed
    /// inline-ops `PyInstance` (`collections.deque`, `io.StringIO`, `io.BytesIO`,
    /// #4200). Keeps `run_bytecode_inner_impl` free of native-cache spills.
    #[inline(never)]
    fn probe_and_exec_inline_ops_native_method_borrowed(
        inst: &pyrust_core::PyInstance,
        regs: &RegSlice,
        name_idx: u16,
        args_base: crate::bytecode::Reg,
        nargs: u8,
        code: &crate::bytecode::FnCode,
        call_site_pc: usize,
    ) -> (InlineOpsNativeProbe, Option<Value>) {
        use crate::bytecode::BuiltinMethodCacheEntry;
        use crate::interpreter::builtin_methods::DirectBorrowedNativeOutcome;

        let demoted = {
            let cache = code.builtin_method_cache.borrow();
            match cache.get(call_site_pc) {
                None | Some(BuiltinMethodCacheEntry::Empty) => {
                    return (InlineOpsNativeProbe::Miss, None);
                }
                Some(BuiltinMethodCacheEntry::Megamorphic) => {
                    return (InlineOpsNativeProbe::Miss, None);
                }
                Some(BuiltinMethodCacheEntry::Container(_)) => BuiltinMethodCacheEntry::Megamorphic,
                Some(BuiltinMethodCacheEntry::NativeMethod(entry)) => {
                    if Rc::as_ptr(&inst.class) != entry.class_ptr.as_ptr() {
                        BuiltinMethodCacheEntry::Megamorphic
                    } else if pyrust_core::class_cache_stamp_matches(
                        inst.class.borrow().mutation_version.get(),
                        entry.class_version,
                        entry.epoch,
                    ) && (inst.attrs.is_empty()
                        || code
                            .names
                            .get(name_idx as usize)
                            .is_some_and(|method| !inst.attrs.contains_key(method.as_str())))
                    {
                        let args_slice = if nargs == 0 {
                            &[]
                        } else {
                            let base = args_base as usize;
                            &(**regs)[base..base + usize::from(nargs)]
                        };
                        return match Self::try_call_direct_native_method_borrowed(
                            entry.method,
                            inst,
                            args_slice,
                        ) {
                            DirectBorrowedNativeOutcome::Done {
                                result,
                                deferred_drop,
                            } => (InlineOpsNativeProbe::Done(result), deferred_drop),
                            DirectBorrowedNativeOutcome::NotHandled { deferred_drop } => {
                                (InlineOpsNativeProbe::NativeHit(entry.method), deferred_drop)
                            }
                        };
                    } else {
                        BuiltinMethodCacheEntry::Empty
                    }
                }
            }
        };
        Self::store_builtin_method_cache(code, call_site_pc, demoted);
        (InlineOpsNativeProbe::Miss, None)
    }

    /// Fill or update an `Insn::CallMethod` site whose receiver is a native
    /// `PyModule` (#4107).
    #[cold]
    #[inline(never)]
    fn update_module_call_method_cache(
        &mut self,
        module: &Rc<std::cell::RefCell<pyrust_core::PyModule>>,
        method: &str,
        code: &crate::bytecode::FnCode,
        call_site_pc: usize,
    ) {
        use crate::bytecode::{AttrCacheEntry, is_attr_cache_site};

        let provider = module.borrow().mutation_state();
        let (same_provider_refresh, deopt) = {
            let cache = code.attr_cache.borrow();
            match cache.get(call_site_pc) {
                Some(AttrCacheEntry::Uncacheable) => return,
                Some(AttrCacheEntry::ModuleAttr(entry)) => {
                    if !entry.provider.same_provider(&provider) {
                        (false, Some(AttrCacheEntry::megamorphic()))
                    } else if entry.provider.matches_cache_version(entry.version)
                        && entry.callee.upgrade().is_some()
                    {
                        // A valid entry declined by hooks or the trampoline:
                        // keep it instead of refilling on every slow call.
                        return;
                    } else {
                        (true, None)
                    }
                }
                Some(
                    AttrCacheEntry::ClassAttr(_)
                    | AttrCacheEntry::NativeClassMethod(_)
                    | AttrCacheEntry::ClassObjAttr(_),
                ) => (false, Some(AttrCacheEntry::megamorphic())),
                _ => (false, None),
            }
        };
        let new_entry = if let Some(entry) = deopt {
            entry
        } else {
            match self.build_module_attr_cache_entry(module, method) {
                Some(entry) => entry,
                None if same_provider_refresh => AttrCacheEntry::Empty,
                None => AttrCacheEntry::Uncacheable,
            }
        };
        code.attr_cache.borrow_mut().set_or_init(
            &code.insns,
            call_site_pc,
            is_attr_cache_site,
            || AttrCacheEntry::Empty,
            new_entry,
        );
    }

    /// Build a `ModuleAttr` cache entry when `module` is an eligible native or
    /// filesystem module and `method` is a non-dunder attribute stored directly
    /// on it (#4107, #4119).
    fn build_module_attr_cache_entry(
        &mut self,
        module: &Rc<std::cell::RefCell<pyrust_core::PyModule>>,
        method: &str,
    ) -> Option<crate::bytecode::AttrCacheEntry> {
        use crate::bytecode::AttrCacheEntry;

        // Exclude all dunders (`__spec__`, `__loader__`, `__dict__`,
        // `__annotations__`, `__getattr__`, synthesized module dunders).
        // `spec_pending` on freshly imported native modules is only observed
        // by `__spec__` / `__loader__` / `__dict__` (all dunders), so
        // non-dunder lookups never trigger spec materialization.
        if method.starts_with("__") && method.ends_with("__") {
            return None;
        }
        let (provider, version, callee) = {
            let borrowed = module.borrow();
            if borrowed.has_deferred_init() || borrowed.live_namespace().is_some() {
                return None;
            }
            let version = borrowed.mutation_state_ref().cache_version()?;
            // Require a live stored/lazy attribute directly in the module's
            // authoritative namespace, excluding PEP 562 `__getattr__`,
            // deletion tombstones, and `types.ModuleType` inherited attributes.
            let callee = borrowed
                .get_attr_value(method)
                .filter(|value| !value.is_unset())?;
            (borrowed.mutation_state(), version, callee)
        };
        let target = self.classify_module_call_target(&callee);
        AttrCacheEntry::module_attr(provider, version, &callee, target)
    }

    /// Classify a resolved native-module attribute into its dispatch target,
    /// reusing the existing registry and `PlainClassPlan` planners.
    fn classify_module_call_target(&mut self, callee: &Value) -> crate::bytecode::ModuleCallTarget {
        use crate::bytecode::ModuleCallTarget;

        match callee.kind() {
            ValueKind::UserFunction(function)
                if matches!(function.kind, pyrust_core::UserFunctionKind::Regular) =>
            {
                ModuleCallTarget::UserFunction
            }
            ValueKind::BuiltinFunction(name) => {
                if let Some(registration) = crate::builtin_registry::lookup_registration(name) {
                    let fast = registration
                        .fast
                        .map(|fast| (fast, registration.min_arity, registration.max_arity));
                    ModuleCallTarget::Builtin {
                        dispatch: registration.dispatch,
                        fast,
                        is_builtin_fn: true,
                    }
                } else {
                    ModuleCallTarget::Generic
                }
            }
            ValueKind::PyClass(class) => {
                if let Some(dispatch) = super::primitive_class_dispatch(class) {
                    let fast = super::try_primitive_class_tags(class)
                        .ok()
                        .and_then(|(canonical_tag, builtin_type_tag)| {
                            canonical_tag
                                .filter(|tag| tag.is_primitive())
                                .map(|tag| tag.canonical_name())
                                .or_else(|| {
                                    builtin_type_tag.map(|tag| {
                                        super::BuiltinTypeClass::from_tag(tag).class_name()
                                    })
                                })
                        })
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
                        });
                    ModuleCallTarget::Builtin {
                        dispatch,
                        fast,
                        is_builtin_fn: false,
                    }
                } else if let Some(plan) = self.resolve_plain_class_plan(class) {
                    ModuleCallTarget::PlainClass(CallBuiltinCacheEntry::PlainClass(Rc::new(plan)))
                } else {
                    ModuleCallTarget::Generic
                }
            }
            _ => ModuleCallTarget::Generic,
        }
    }

    /// Reset a stale `ModuleAttr` cache slot back to `Empty` (never terminal
    /// `Uncacheable`) so the generic path can refill cleanly.
    #[cold]
    #[inline(never)]
    fn reset_module_attr_cache_empty(code: &crate::bytecode::FnCode, call_site_pc: usize) {
        use crate::bytecode::{AttrCacheEntry, is_attr_cache_site};

        code.attr_cache.borrow_mut().set_or_init(
            &code.insns,
            call_site_pc,
            is_attr_cache_site,
            || AttrCacheEntry::Empty,
            AttrCacheEntry::Empty,
        );
    }

    /// Refresh a stale `PlainClassPlan` on a `ModuleAttr` hit, reusing the
    /// existing `Rc<PlainClassPlan>` on unrelated class mutations and resetting
    /// the slot to `Empty` when the class stops being plain.
    #[cold]
    #[inline(never)]
    fn refresh_module_plain_class_plan(
        &mut self,
        class: &Rc<std::cell::RefCell<pyrust_core::PyClass>>,
        plan: &Rc<super::calls::PlainClassPlan>,
        code: &crate::bytecode::FnCode,
        call_site_pc: usize,
    ) -> Option<Rc<super::calls::PlainClassPlan>> {
        use crate::bytecode::{AttrCacheEntry, ModuleCallTarget, is_attr_cache_site};

        let Some(fresh) = self.resolve_plain_class_plan(class) else {
            Self::reset_module_attr_cache_empty(code, call_site_pc);
            return None;
        };
        if plan.refresh_from(&fresh) {
            return Some(Rc::clone(plan));
        }
        let fresh = Rc::new(fresh);
        if let Some(AttrCacheEntry::ModuleAttr(entry)) = code
            .attr_cache
            .borrow_mut()
            .get_mut_or_init(&code.insns, call_site_pc, is_attr_cache_site, || {
                AttrCacheEntry::Empty
            })
        {
            entry.target =
                ModuleCallTarget::PlainClass(CallBuiltinCacheEntry::PlainClass(Rc::clone(&fresh)));
        }
        Some(fresh)
    }

    /// Probe and execute a cached native-module `Insn::CallMethod` hit (#4107).
    /// Kept out of line from `run_bytecode_inner_impl` so hot non-module method
    /// calls keep their exact stack frame and codegen.
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn try_exec_module_call_method(
        &mut self,
        regs: &mut RegSlice,
        num_locals: crate::bytecode::Reg,
        dst: crate::bytecode::Reg,
        obj: crate::bytecode::Reg,
        args_base: crate::bytecode::Reg,
        nargs: u8,
        code: &crate::bytecode::FnCode,
        call_site_pc: usize,
    ) -> Result<ModuleCallMethodOutcome> {
        use crate::bytecode::{AttrCacheEntry, ModuleCallTarget};

        // Any active trace / profile / `sys.monitoring` hook observes the
        // generic `exec_call_method` path.
        if self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS != 0 {
            return Ok(ModuleCallMethodOutcome::Miss);
        }

        enum ResolvedModuleCall {
            UserFunction(Rc<UserFunction>),
            BuiltinFast(crate::builtin_registry::BuiltinFastDispatchFn),
            BuiltinExpanded {
                callee: Value,
                dispatch: crate::builtin_registry::BuiltinDispatchFn,
                is_builtin_fn: bool,
            },
            PlainClass {
                class: Rc<std::cell::RefCell<pyrust_core::PyClass>>,
                plan: Rc<super::calls::PlainClassPlan>,
            },
            Generic(Value),
            ResetEmpty,
            Miss,
        }

        let resolved = {
            let Some(pyrust_core::Opaque::PyModule(module)) =
                regs[obj as usize].as_some().and_then(Value::as_opaque)
            else {
                return Ok(ModuleCallMethodOutcome::Miss);
            };
            let cache = code.attr_cache.borrow();
            match cache.get(call_site_pc) {
                Some(AttrCacheEntry::ModuleAttr(entry)) => {
                    let borrowed = module.borrow();
                    let mod_state = borrowed.mutation_state_ref();
                    if !entry.provider.same_provider(mod_state) {
                        ResolvedModuleCall::Miss
                    } else if !entry.provider.matches_cache_version(entry.version) {
                        ResolvedModuleCall::ResetEmpty
                    } else {
                        match &entry.target {
                            ModuleCallTarget::UserFunction => {
                                match entry.callee.upgrade_user_function() {
                                    Some(f) => ResolvedModuleCall::UserFunction(f),
                                    None => ResolvedModuleCall::ResetEmpty,
                                }
                            }
                            ModuleCallTarget::Builtin {
                                dispatch,
                                fast,
                                is_builtin_fn,
                            } => {
                                let base = args_base as usize;
                                let end = base + nargs as usize;
                                if let Some((fast_fn, min_arity, max_arity)) = *fast
                                    && (min_arity..=max_arity).contains(&nargs)
                                    && end <= regs.len()
                                    && !(**regs)[base..end].iter().any(Value::is_unset)
                                {
                                    ResolvedModuleCall::BuiltinFast(fast_fn)
                                } else {
                                    match entry.callee.upgrade() {
                                        Some(callee) => ResolvedModuleCall::BuiltinExpanded {
                                            callee,
                                            dispatch: *dispatch,
                                            is_builtin_fn: *is_builtin_fn,
                                        },
                                        None => ResolvedModuleCall::ResetEmpty,
                                    }
                                }
                            }
                            ModuleCallTarget::PlainClass(CallBuiltinCacheEntry::PlainClass(
                                plan,
                            )) => match entry.callee.upgrade() {
                                Some(callee) => match callee.as_some().and_then(Value::as_opaque) {
                                    Some(pyrust_core::Opaque::PyClass(class)) => {
                                        ResolvedModuleCall::PlainClass {
                                            class: Rc::clone(class),
                                            plan: Rc::clone(plan),
                                        }
                                    }
                                    _ => ResolvedModuleCall::ResetEmpty,
                                },
                                None => ResolvedModuleCall::ResetEmpty,
                            },
                            ModuleCallTarget::ReadOnly
                            | ModuleCallTarget::PlainClass(_)
                            | ModuleCallTarget::Generic => match entry.callee.upgrade() {
                                Some(callee) => ResolvedModuleCall::Generic(callee),
                                None => ResolvedModuleCall::ResetEmpty,
                            },
                        }
                    }
                }
                _ => ResolvedModuleCall::Miss,
            }
            // `cache` borrow dropped here before invoking any callee or mutating the cache.
        };

        match resolved {
            ResolvedModuleCall::Miss => Ok(ModuleCallMethodOutcome::Miss),
            ResolvedModuleCall::ResetEmpty => {
                Self::reset_module_attr_cache_empty(code, call_site_pc);
                Ok(ModuleCallMethodOutcome::Miss)
            }
            ResolvedModuleCall::UserFunction(f) => Ok(ModuleCallMethodOutcome::TrampUserFn(f)),
            ResolvedModuleCall::BuiltinFast(fast_fn) => {
                let base = args_base as usize;
                let end = base + nargs as usize;
                Ok(ModuleCallMethodOutcome::Done(fast_fn(
                    self,
                    &(**regs)[base..end],
                )?))
            }
            ResolvedModuleCall::BuiltinExpanded {
                callee,
                dispatch,
                is_builtin_fn,
            } => {
                let result = self.exec_module_builtin_expanded(
                    regs,
                    num_locals,
                    args_base,
                    nargs,
                    &callee,
                    dispatch,
                    is_builtin_fn,
                    code,
                    call_site_pc,
                )?;
                Ok(ModuleCallMethodOutcome::Done(result))
            }
            ResolvedModuleCall::PlainClass { class, plan } => {
                let plan = if plan.is_current(&class) {
                    plan
                } else {
                    let Some(refreshed) =
                        self.refresh_module_plain_class_plan(&class, &plan, code, call_site_pc)
                    else {
                        return Ok(ModuleCallMethodOutcome::Miss);
                    };
                    refreshed
                };
                if plan.is_allocation_only() && !plan.is_exception_layout() && nargs == 0 {
                    return Ok(ModuleCallMethodOutcome::Done(
                        self.allocate_plain_instance(&class, &plan),
                    ));
                }
                if plan.trampoline_init().is_some() && (args_base == dst + 1 || nargs == 0) {
                    return Ok(ModuleCallMethodOutcome::TrampPlainClass { class, plan });
                }
                let result = self.exec_module_plain_class_native(
                    regs,
                    num_locals,
                    args_base,
                    nargs,
                    &class,
                    &plan,
                    code,
                    call_site_pc,
                )?;
                Ok(ModuleCallMethodOutcome::Done(result))
            }
            ResolvedModuleCall::Generic(callee) => {
                let result = self.exec_module_generic_call(
                    regs,
                    num_locals,
                    obj,
                    args_base,
                    nargs,
                    callee,
                    code,
                    call_site_pc,
                )?;
                Ok(ModuleCallMethodOutcome::Done(result))
            }
        }
    }

    /// Execute a cached native-module `PlainClassPlan` natively with exact
    /// caller-line bookkeeping (#4107).
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn exec_module_plain_class_native(
        &mut self,
        regs: &RegSlice,
        num_locals: crate::bytecode::Reg,
        args_base: crate::bytecode::Reg,
        nargs: u8,
        class: &Rc<std::cell::RefCell<pyrust_core::PyClass>>,
        plan: &super::calls::PlainClassPlan,
        code: &crate::bytecode::FnCode,
        call_site_pc: usize,
    ) -> Result<Value> {
        if plan.has_reg_window_fast_path() && !plan.is_allocation_only() {
            let base = args_base as usize;
            let count = nargs as usize;
            if let Some(end) = base.checked_add(count)
                && end <= regs.len()
            {
                let arg_slice = &(**regs)[base..end];
                if arg_slice.iter().any(Value::is_unset) {
                    for i in 0..crate::bytecode::Reg::from(nargs) {
                        if regs[(args_base + i) as usize].is_unset() {
                            vm_read(regs, args_base + i, num_locals)?;
                        }
                    }
                }
                let fast_result = if args_base >= 1 {
                    self.construct_planned_native_from_regs(
                        regs,
                        num_locals,
                        args_base - 1,
                        nargs,
                        class,
                        plan,
                    )?
                } else if nargs == 0 && !regs.is_empty() {
                    self.construct_planned_native_from_regs(regs, num_locals, 0, 0, class, plan)?
                } else if args_base == 0 && count <= 7 {
                    let mut win = [
                        Value::unset(),
                        Value::unset(),
                        Value::unset(),
                        Value::unset(),
                        Value::unset(),
                        Value::unset(),
                        Value::unset(),
                        Value::unset(),
                    ];
                    for (dst, src) in win[1..=count].iter_mut().zip(arg_slice.iter()) {
                        *dst = src.clone_inline_fast();
                    }
                    // SAFETY: `win` stays live and unaliased for the duration of `win_slice`.
                    let win_slice = unsafe { RegSlice::from_raw(win.as_mut_ptr(), 1 + count) };
                    self.construct_planned_native_from_regs(&win_slice, 0, 0, nargs, class, plan)?
                } else {
                    None
                };
                if let Some(instance) = fast_result {
                    return Ok(instance);
                }
            }
        }
        let cur_line = code.line_at(call_site_pc);
        if nargs == 0 {
            if cur_line != 0 {
                self.cold
                    .call_site_lines
                    .push((regs.non_null_ptr().as_ptr(), cur_line));
            }
            let result = self.construct_plain_class(class, plan, &[]);
            if cur_line != 0 {
                self.cold.call_site_lines.pop();
            }
            return result;
        }
        let mut buf = std::mem::take(&mut self.call_arg_buf);
        buf.clear();
        for i in 0..crate::bytecode::Reg::from(nargs) {
            match vm_read(regs, args_base + i, num_locals) {
                Ok(value) => buf.push(ExpandedCallArg { name: None, value }),
                Err(error) => {
                    buf.clear();
                    self.call_arg_buf = buf;
                    return Err(error);
                }
            }
        }
        if cur_line != 0 {
            self.cold
                .call_site_lines
                .push((regs.non_null_ptr().as_ptr(), cur_line));
        }
        let result = self.construct_plain_class(class, plan, &buf);
        if cur_line != 0 {
            self.cold.call_site_lines.pop();
        }
        buf.clear();
        self.call_arg_buf = buf;
        result
    }

    /// Execute a cached native-module built-in or primitive class through its
    /// pre-resolved registry dispatch (#4107).
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn exec_module_builtin_expanded(
        &mut self,
        regs: &RegSlice,
        num_locals: crate::bytecode::Reg,
        args_base: crate::bytecode::Reg,
        nargs: u8,
        callee: &Value,
        dispatch: crate::builtin_registry::BuiltinDispatchFn,
        is_builtin_fn: bool,
        code: &crate::bytecode::FnCode,
        call_site_pc: usize,
    ) -> Result<Value> {
        Self::publish_frame_line_for_builtin(callee, code, call_site_pc);
        let cur_line = if is_builtin_fn {
            0
        } else {
            code.line_at(call_site_pc)
        };
        if nargs == 0 {
            if cur_line != 0 {
                self.cold
                    .call_site_lines
                    .push((regs.non_null_ptr().as_ptr(), cur_line));
            }
            let result = dispatch(self, &[]);
            if cur_line != 0 {
                self.cold.call_site_lines.pop();
            }
            return result;
        }
        let mut buf = std::mem::take(&mut self.call_arg_buf);
        buf.clear();
        for i in 0..crate::bytecode::Reg::from(nargs) {
            match vm_read(regs, args_base + i, num_locals) {
                Ok(value) => buf.push(ExpandedCallArg { name: None, value }),
                Err(error) => {
                    buf.clear();
                    self.call_arg_buf = buf;
                    return Err(error);
                }
            }
        }
        if cur_line != 0 {
            self.cold
                .call_site_lines
                .push((regs.non_null_ptr().as_ptr(), cur_line));
        }
        let result = dispatch(self, &buf);
        if cur_line != 0 {
            self.cold.call_site_lines.pop();
        }
        buf.clear();
        self.call_arg_buf = buf;
        result
    }

    /// Execute a cached native-module generic callable (metaclass `__call__`,
    /// callable instance, generator function, etc.) without repeating module
    /// lookup (#4107).
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn exec_module_generic_call(
        &mut self,
        regs: &RegSlice,
        num_locals: crate::bytecode::Reg,
        obj: crate::bytecode::Reg,
        args_base: crate::bytecode::Reg,
        nargs: u8,
        callee: Value,
        code: &crate::bytecode::FnCode,
        call_site_pc: usize,
    ) -> Result<Value> {
        let receiver = regs[obj as usize].clone();
        Self::publish_frame_line_for_builtin(&callee, code, call_site_pc);
        let cur_line = if matches!(callee.kind(), ValueKind::BuiltinFunction(_)) {
            0
        } else {
            code.line_at(call_site_pc)
        };
        if nargs == 0 {
            if cur_line != 0 {
                self.cold
                    .call_site_lines
                    .push((regs.non_null_ptr().as_ptr(), cur_line));
            }
            let result =
                self.call_resolved_method(&receiver, callee, &[], ResolvedMethodCallShape::Fused);
            if cur_line != 0 {
                self.cold.call_site_lines.pop();
            }
            return result;
        }
        let mut buf = std::mem::take(&mut self.call_arg_buf);
        buf.clear();
        for i in 0..crate::bytecode::Reg::from(nargs) {
            match vm_read(regs, args_base + i, num_locals) {
                Ok(value) => buf.push(ExpandedCallArg { name: None, value }),
                Err(error) => {
                    buf.clear();
                    self.call_arg_buf = buf;
                    return Err(error);
                }
            }
        }
        if cur_line != 0 {
            self.cold
                .call_site_lines
                .push((regs.non_null_ptr().as_ptr(), cur_line));
        }
        let result =
            self.call_resolved_method(&receiver, callee, &buf, ResolvedMethodCallShape::Fused);
        if cur_line != 0 {
            self.cold.call_site_lines.pop();
        }
        buf.clear();
        self.call_arg_buf = buf;
        result
    }
}

/// Typed dispatch target recovered from a warm per-site built-in method cache
/// entry (#3379).  The handles are opaque `builtin_methods` decisions; the
/// fast path only validates that the receiver still has the cached shape.
enum BuiltinMethodSiteHit {
    Container(crate::interpreter::DirectContainerMethod),
    /// Completed directly under the probe's single `inst_rc.borrow()`
    /// (`collections.deque` push/pop, #4200); caller must drop `deferred_drop`
    /// after the cache and instance borrows have ended.
    Done {
        result: Result<Value>,
        deferred_drop: Option<Value>,
    },
    Native {
        handle: crate::interpreter::DirectNativeMethod,
        deferred_drop: Option<Value>,
    },
    /// No usable entry.  `fillable` is true while the site is still `Empty`,
    /// so the caller may record a target without re-borrowing the cache.
    Miss {
        fillable: bool,
    },
}

impl Interpreter {
    /// Probe `code.builtin_method_cache` for `receiver` at `call_site_pc`.
    ///
    /// Container entries require an exact container of the cached kind.
    /// Native-method entries apply the same guards as a `ClassAttr` method
    /// entry: receiver class identity, class mutation version, global class
    /// epoch, and no instance-dict shadow of `method`.  Non-reentrant `deque`
    /// ops execute directly under that single `inst_rc` borrow (#4200).
    /// A different receiver shape demotes the site to `Megamorphic`; a stale
    /// stamp or shadow on the same class resets it to `Empty` so the generic
    /// path may refill it.
    #[inline]
    fn probe_builtin_method_cache(
        receiver: &Value,
        name_idx: u16,
        args: &[Value],
        code: &crate::bytecode::FnCode,
        call_site_pc: usize,
    ) -> BuiltinMethodSiteHit {
        use crate::bytecode::BuiltinMethodCacheEntry;
        use crate::interpreter::builtin_methods::DirectBorrowedNativeOutcome;

        let demoted = {
            let cache = code.builtin_method_cache.borrow();
            match cache.get(call_site_pc) {
                None | Some(BuiltinMethodCacheEntry::Empty) => {
                    return BuiltinMethodSiteHit::Miss { fillable: true };
                }
                Some(BuiltinMethodCacheEntry::Megamorphic) => {
                    return BuiltinMethodSiteHit::Miss { fillable: false };
                }
                Some(BuiltinMethodCacheEntry::Container(handle)) => {
                    if handle.receiver_matches(receiver.as_some()) {
                        return BuiltinMethodSiteHit::Container(*handle);
                    }
                    BuiltinMethodCacheEntry::Megamorphic
                }
                Some(BuiltinMethodCacheEntry::NativeMethod(entry)) => {
                    match receiver.as_some().and_then(Value::as_py_instance_rc) {
                        Some(inst_rc) => {
                            let inst = inst_rc.borrow();
                            if Rc::as_ptr(&inst.class) != entry.class_ptr.as_ptr() {
                                BuiltinMethodCacheEntry::Megamorphic
                            } else if pyrust_core::class_cache_stamp_matches(
                                inst.class.borrow().mutation_version.get(),
                                entry.class_version,
                                entry.epoch,
                            ) && (inst.attrs.is_empty()
                                || code.names.get(name_idx as usize).is_some_and(|method| {
                                    !inst.attrs.contains_key(method.as_str())
                                }))
                            {
                                return match Self::try_call_direct_native_method_borrowed(
                                    entry.method,
                                    &inst,
                                    args,
                                ) {
                                    DirectBorrowedNativeOutcome::Done {
                                        result,
                                        deferred_drop,
                                    } => BuiltinMethodSiteHit::Done {
                                        result,
                                        deferred_drop,
                                    },
                                    DirectBorrowedNativeOutcome::NotHandled { deferred_drop } => {
                                        BuiltinMethodSiteHit::Native {
                                            handle: entry.method,
                                            deferred_drop,
                                        }
                                    }
                                };
                            } else {
                                BuiltinMethodCacheEntry::Empty
                            }
                        }
                        None => BuiltinMethodCacheEntry::Megamorphic,
                    }
                }
            }
        };
        let fillable = matches!(demoted, BuiltinMethodCacheEntry::Empty);
        Self::store_builtin_method_cache(code, call_site_pc, demoted);
        BuiltinMethodSiteHit::Miss { fillable }
    }

    /// Record the typed container route for an exact-container receiver at a
    /// site the probe reported as still `Empty`.  Receivers or names without a
    /// typed route (dunders, name-routed text/tuple methods, unknown names)
    /// mark the site `Megamorphic` so it is never re-resolved.
    #[cold]
    #[inline(never)]
    fn fill_builtin_container_method_cache(
        receiver: &Value,
        method: &str,
        code: &crate::bytecode::FnCode,
        call_site_pc: usize,
    ) {
        use crate::bytecode::BuiltinMethodCacheEntry;

        let entry = match crate::interpreter::DirectContainerMethod::resolve(receiver, method) {
            Some(handle) => BuiltinMethodCacheEntry::Container(handle),
            None => BuiltinMethodCacheEntry::Megamorphic,
        };
        Self::store_builtin_method_cache(code, call_site_pc, entry);
    }

    /// Record a native-class method target alongside a fresh `ClassAttr`
    /// method fill.  `unbound` is the class attribute the attribute domain's
    /// method cache plan approved; `builtin_methods` decides whether it has a
    /// direct dispatch target.  Returns `true` when `builtin_method_cache`
    /// took ownership of the site.
    fn fill_builtin_native_method_cache(
        class: &Rc<std::cell::RefCell<pyrust_core::PyClass>>,
        class_version: u64,
        epoch: u64,
        unbound: &Value,
        code: &crate::bytecode::FnCode,
        call_site_pc: usize,
    ) -> bool {
        use crate::bytecode::{BuiltinMethodCacheEntry, NativeMethodCacheEntry};

        let fillable = matches!(
            code.builtin_method_cache.borrow().get(call_site_pc),
            None | Some(BuiltinMethodCacheEntry::Empty)
        );
        if !fillable {
            return false;
        }
        let Some(method) = crate::interpreter::DirectNativeMethod::resolve(unbound) else {
            return false;
        };
        let entry = BuiltinMethodCacheEntry::NativeMethod(Box::new(NativeMethodCacheEntry {
            class_ptr: Rc::downgrade(class),
            class_version,
            epoch,
            method,
        }));
        Self::store_builtin_method_cache(code, call_site_pc, entry);
        true
    }

    #[cold]
    #[inline(never)]
    fn store_builtin_method_cache(
        code: &crate::bytecode::FnCode,
        call_site_pc: usize,
        entry: crate::bytecode::BuiltinMethodCacheEntry,
    ) {
        code.builtin_method_cache.borrow_mut().set_or_init(
            &code.insns,
            call_site_pc,
            crate::bytecode::is_builtin_method_cache_site,
            || crate::bytecode::BuiltinMethodCacheEntry::Empty,
            entry,
        );
    }
}

#[cfg(test)]
mod with_special_method_tests {
    // #4033: the fused `with` special-method load resolves only a plain Python
    // function found on an unshadowed class. Python-visible behaviour is
    // pinned by `tests/cases/runtime/test_with_method_fusion_4033.py`; these
    // tests pin the route choice and that instance-dict `__enter__` /
    // `__exit__` overrides keep pyrust's existing generic-route behaviour.
    use super::{Interpreter, RegSlice, Value, ValueKind};
    use crate::bytecode::{FnCode, Insn};

    fn run(source: &str) -> Interpreter {
        let mut interpreter = Interpreter::default();
        let tokens = crate::lexer::Lexer::new(source).unwrap().into_tokens();
        let program = crate::parser::Parser::new(tokens).parse_program().unwrap();
        interpreter.exec_program(&program, false).unwrap();
        interpreter
    }

    fn global(interpreter: &Interpreter, name: &str) -> Value {
        interpreter
            .lookup_name(name)
            .unwrap()
            .unwrap_or_else(|| panic!("global {name} must be bound"))
    }

    fn strings(items: &[&str]) -> Value {
        Value::list(items.iter().map(|s| Value::string(*s)).collect())
    }

    const CM: &str = "\
class CM:
    def __enter__(self):
        return 'class-enter'
    def __exit__(self, t, v, tb):
        return False
def use(cm):
    with cm as v:
        return v
";

    #[test]
    fn instance_dict_special_methods_keep_the_generic_route() {
        let source = format!(
            "{CM}\
def boom(cm):
    with cm:
        raise KeyError('k')
    return 'suppressed'
plain = CM()
warm = [use(plain) for _ in range(5)]
over = CM()
over.__enter__ = lambda: 'instance-enter'
over.__exit__ = lambda t, v, tb: True
overridden = [use(over) for _ in range(3)]
after = [use(plain) for _ in range(3)]
suppressed = [boom(over) for _ in range(3)]
"
        );
        let interpreter = run(&source);
        assert_eq!(global(&interpreter, "warm"), strings(&["class-enter"; 5]));
        assert_eq!(
            global(&interpreter, "overridden"),
            strings(&["instance-enter"; 3])
        );
        assert_eq!(global(&interpreter, "after"), strings(&["class-enter"; 3]));
        assert_eq!(
            global(&interpreter, "suppressed"),
            strings(&["suppressed"; 3])
        );
    }

    #[test]
    fn fused_load_resolves_only_unshadowed_plain_functions() {
        let source = format!(
            "{CM}\
plain = CM()
for _ in range(5):
    use(plain)
over = CM()
over.__enter__ = lambda: 'instance-enter'
over.__exit__ = lambda t, v, tb: True
"
        );
        let interpreter = run(&source);
        let function = global(&interpreter, "use");
        let ValueKind::UserFunction(function) = function.kind() else {
            panic!("use must be a Python function");
        };
        let code = function
            .precompiled_code
            .as_deref()
            .and_then(|code| code.downcast_ref::<FnCode>())
            .expect("a Python function carries its bytecode");
        let sites: Vec<(usize, crate::bytecode::Reg, u16)> = code
            .insns
            .iter()
            .enumerate()
            .filter_map(|(pc, insn)| match insn {
                Insn::LoadSpecialForWith { obj, name_idx, .. } => Some((pc, *obj, *name_idx)),
                _ => None,
            })
            .collect();
        assert_eq!(sites.len(), 3, "enter, normal exit and exceptional exit");

        let resolve = |receiver: &Value| -> Vec<Option<String>> {
            sites
                .iter()
                .map(|&(pc, obj, name_idx)| {
                    let mut slots = vec![Value::none(); code.num_regs as usize];
                    slots[obj as usize] = receiver.clone();
                    // SAFETY: `slots` outlives `regs` and is not otherwise accessed.
                    let regs = unsafe { RegSlice::from_raw(slots.as_mut_ptr(), slots.len()) };
                    let resolved =
                        Interpreter::resolve_special_method_cached(&regs, obj, name_idx, code, pc);
                    resolved.map(|value| match value.kind() {
                        ValueKind::UserFunction(f) => f.name.to_string(),
                        _ => panic!("the fused load resolves only Python functions"),
                    })
                })
                .collect()
        };
        // The warm loop never raised, so the exceptional-exit site stays cold.
        let plain = resolve(&global(&interpreter, "plain"));
        assert_eq!(
            plain,
            [
                Some("__enter__".to_string()),
                Some("__exit__".to_string()),
                None
            ]
        );
        // An instance-dict `__enter__` / `__exit__` shadows the class method:
        // the fused load declines and the generic `GetAttrForWith` path runs.
        assert_eq!(resolve(&global(&interpreter, "over")), [None, None, None]);
        // A non-instance receiver never resolves.
        assert_eq!(resolve(&Value::int(1)), [None, None, None]);
    }
}

#[cfg(test)]
mod v22_u4_module_native_init_tests {
    use super::{Interpreter, RegSlice, Value, ValueKind};
    use crate::bytecode::{FnCode, Insn};

    #[test]
    fn module_native_init_fast_skips_call_arg_buf_staging() {
        let mut interp = Interpreter::default();
        interp
            .exec_source(
                "import io\ndef make_a(pad, d):\n    return io.BytesIO(d)\ndef make_zero(d):\n    return io.BytesIO(d)\nfor _ in range(5):\n    make_a(0, b'abc')\n    make_zero(b'abc')\n",
                None,
                None,
            )
            .expect("warmup must succeed");

        for (fn_name, arg_slot, arg_val) in [
            ("make_a", 1usize, Value::bytes_from_slice(b"xyz")),
            ("make_zero", 0usize, Value::bytes_from_slice(b"uvw")),
        ] {
            let func = interp.lookup_name(fn_name).unwrap().expect("fn global");
            let ValueKind::UserFunction(uf) = func.kind() else {
                panic!("expected UserFunction");
            };
            let code = uf
                .precompiled_code
                .as_deref()
                .and_then(|any| any.downcast_ref::<FnCode>())
                .expect("FnCode");
            let Some((call_pc, dst, obj, args_base, nargs)) = code
                .insns
                .iter()
                .enumerate()
                .find_map(|(pc, insn)| match insn {
                    Insn::CallMethod {
                        dst,
                        obj,
                        args_base,
                        nargs,
                        ..
                    } if *nargs == 1 => Some((pc, *dst, *obj, *args_base, *nargs)),
                    _ => None,
                })
            else {
                panic!("expected 1-arg CallMethod in {fn_name}");
            };
            let io_mod = interp.lookup_name("io").unwrap().expect("io module");
            let mut regs = vec![Value::unset(); code.num_regs as usize];
            regs[obj as usize] = io_mod;
            regs[arg_slot] = arg_val.clone();
            // Reset scratch buffer capacity so any staging push allocates visibly.
            interp.call_arg_buf = Vec::new();
            // SAFETY: `regs` remains allocated and unaliased for the duration of `reg_slice`.
            let mut reg_slice = unsafe { RegSlice::from_raw(regs.as_mut_ptr(), regs.len()) };
            let outcome = interp
                .try_exec_module_call_method(
                    &mut reg_slice,
                    code.num_locals,
                    dst,
                    obj,
                    args_base,
                    nargs,
                    code,
                    call_pc,
                )
                .expect("warm module NativeInitFast must succeed");
            assert_eq!(
                interp.call_arg_buf.capacity(),
                0,
                "{fn_name} (args_base={args_base}) must not stage into call_arg_buf"
            );
            let super::ModuleCallMethodOutcome::Done(bio) = outcome else {
                panic!("{fn_name} must hit ModuleCallMethodOutcome::Done");
            };
            let gv = interp.get_attr(&bio, "getvalue").expect("getvalue");
            let out = interp
                .call_function_expanded(gv, &[])
                .expect("call getvalue");
            assert_eq!(out.as_bytes(), arg_val.as_bytes());
        }
    }
}
