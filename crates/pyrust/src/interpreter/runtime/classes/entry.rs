/// Cold helper: attach evaluated per-closure default values onto the
/// prototype's shared immutable `meta` slice without heap-allocating a fresh
/// `Rc<[UserFunctionParam]>` (#4149).
#[inline(never)]
fn build_params_with_defaults(
    meta: &Rc<[UserFunctionParam]>,
    default_count: usize,
    regs: &RegSlice,
    defs_base: crate::bytecode::Reg,
    num_locals: crate::bytecode::Reg,
) -> Result<pyrust_core::UserFunctionParams> {
    let base = defs_base as usize;
    let slice = &(**regs)[base..base + default_count];
    if slice.iter().any(Value::is_unset) {
        for i in 0..default_count {
            vm_read(regs, defs_base + i as u32, num_locals)?;
        }
    }
    let defaults = pyrust_core::UserFunctionDefaults::from_slice(slice);
    Ok(pyrust_core::UserFunctionParams::with_meta_and_defaults(
        Rc::clone(meta),
        defaults,
    ))
}

/// Cold helper: capture evaluated annotation register values lazily into
/// [`pyrust_core::UserFunctionAnnotations::Pending`] without building or
/// hashing a `PyDict` at `MakeFunction` time (#4149).
#[inline(never)]
fn build_pending_annotations(
    proto: &crate::bytecode::FnProto,
    regs: &RegSlice,
    annots_base: crate::bytecode::Reg,
    num_locals: crate::bytecode::Reg,
) -> Result<pyrust_core::UserFunctionAnnotations> {
    let count = proto.annotation_keys.len();
    let base = annots_base as usize;
    let slice = &(**regs)[base..base + count];
    if slice.iter().any(Value::is_unset) {
        for i in 0..count {
            vm_read(regs, annots_base + i as u32, num_locals)?;
        }
    }
    Ok(pyrust_core::UserFunctionAnnotations::pending_from_slice(
        proto.annotation_key_values(),
        slice,
    ))
}

// Function/class statement materialization and metaclass orchestration.
impl Interpreter {
    /// Build a user function value from a compiled `FnProto`.
    ///
    /// Extracted from the `MakeFunction` VM dispatch arm so that changes to
    /// function-construction semantics (annotations, defaults, etc.) only
    /// require touching this method rather than vm.rs.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn exec_make_function(
        &mut self,
        code: &crate::bytecode::FnCode,
        regs: &RegSlice,
        cells: CellSlice,
        num_locals: crate::bytecode::Reg,
        proto_idx: u16,
        defs_base: crate::bytecode::Reg,
        annots_base: crate::bytecode::Reg,
    ) -> Result<Value> {
        let proto = code.fn_protos.get(proto_idx as usize).ok_or_else(|| {
            PyError::runtime(format!(
                "bytecode error: fn_proto index {} out of range (pool size {})",
                proto_idx,
                code.fn_protos.len()
            ))
        })?;
        let proto_code = Rc::clone(&proto.code);
        let proto_cold_meta = Rc::clone(&proto.cold_meta);
        let proto_param_binds = Rc::clone(&proto.param_binds);
        let proto_self_bind = proto.self_bind;
        let is_memo_pure = proto.is_memo_pure;
        let memo_positional_parameter_count = proto.memo_positional_parameter_count;
        let trampoline_arity = proto.trampoline_arity;
        let proto_doc = proto.docstring_value();
        let mut closure_cells: smallvec::SmallVec<[pyrust_core::CellSlot; 2]> =
            smallvec::SmallVec::new();
        if !proto.closure_capture_map.is_empty() {
            if proto.closure_capture_map.len() > 2 {
                closure_cells.reserve(proto.closure_capture_map.len());
            }
            let active_cells = cells.as_slice();
            for src in &proto.closure_capture_map {
                match *src {
                    crate::bytecode::CaptureSource::EnclosingCell(idx) => {
                        closure_cells.push(active_cells[idx as usize].clone());
                    }
                }
            }
        }

        let params = if proto.default_count == 0 {
            proto.static_params.clone()
        } else {
            build_params_with_defaults(
                &proto.static_params.meta,
                proto.default_count as usize,
                regs,
                defs_base,
                num_locals,
            )?
        };
        // #2256 / #4134 / #4149: keep unannotated functions `Empty` and capture
        // annotated functions into lazy `Pending` storage — deferring `PyDict`
        // allocation and key hashing until first `f.__annotations__` access.
        let annotations = if proto.annotation_keys.is_empty() {
            pyrust_core::UserFunctionAnnotations::Empty
        } else {
            build_pending_annotations(proto, regs, annots_base, num_locals)?
        };
        // #4039 / #4208: CPython's `PyFunction_New` stores `globals["__name__"]`
        // verbatim (or `None` when absent) and snapshots any custom
        // `__builtins__` provider. Probe both root-namespace memos in a single
        // `self.env.borrow()` on the hot path, falling back only on cache miss.
        let (module_cached, builtins_cached) = {
            let env_ref = self.env.borrow();
            (
                env_ref.cached_module_name_capture(),
                env_ref.cached_builtins_capture(),
            )
        };
        let module = match module_cached {
            Some(captured) => captured,
            None => self.capture_globals_module_name_for_env(&self.env),
        };
        let module = if module.is_unset() {
            Value::none()
        } else {
            module
        };
        let builtins_override = match builtins_cached {
            pyrust_core::BuiltinsCaptureCache::Canonical => None,
            pyrust_core::BuiltinsCaptureCache::Custom(val) => Some(val),
            pyrust_core::BuiltinsCaptureCache::Miss => {
                self.capture_function_builtins_for_env(&self.env)
            }
        };
        let func = UserFunction::new_regular_pooled(
            proto_cold_meta,
            module,
            proto_doc,
            annotations,
            params,
            proto_param_binds,
            memo_positional_parameter_count,
            trampoline_arity,
            proto_self_bind,
            Rc::clone(&self.env),
            closure_cells,
            is_memo_pure,
            Some(proto_code as Rc<dyn std::any::Any>),
            builtins_override,
        );
        Ok(Value::user_function(func))
    }

    /// Construct a class value from a compiled `FnProto` body.
    ///
    /// Extracted from the `MakeClass` VM dispatch arm so that changes to
    /// class-construction semantics (__slots__, PEP 487/695, etc.) only
    /// require touching this method rather than vm.rs.  The per-phase work is
    /// split into helpers below to keep this top-level flow readable:
    /// seed regs -> run body -> collect attrs -> resolve bases -> build class
    /// -> run PEP 487 hooks.
    // VM instruction entry: the arg list is the decoded `MakeClass` operands
    // (proto/bases/name/kwargs registers); packing them into a struct only moves
    // the operand list without simplifying the call site.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn exec_make_class(
        &mut self,
        code: &crate::bytecode::FnCode,
        regs: &RegSlice,
        cells: CellSlice,
        num_locals: crate::bytecode::Reg,
        proto_idx: u16,
        bases_base: crate::bytecode::Reg,
        bases_n: u32,
        name_idx: u16,
        kwarg_base: crate::bytecode::Reg,
        kwarg_n: u32,
    ) -> Result<Value> {
        let class_name = code
            .names
            .get(name_idx as usize)
            .ok_or_else(|| {
                PyError::runtime(format!(
                    "bytecode error: name index {} out of range (pool size {})",
                    name_idx,
                    code.names.len()
                ))
            })?
            .to_string();
        let proto = code.fn_protos.get(proto_idx as usize).ok_or_else(|| {
            PyError::runtime(format!(
                "bytecode error: fn_proto index {} out of range (pool size {})",
                proto_idx,
                code.fn_protos.len()
            ))
        })?;
        let class_code = Rc::clone(&proto.code);
        let local_index = Rc::clone(&proto.local_index);
        // Classes (one per `def`) take an owned `String`; the `Rc<str>` sharing
        // of #2256 targets the many-closures-per-def case, not class objects.
        let proto_qualname = proto.qualname.to_string();
        let proto_global_names = Rc::clone(&proto.global_names);
        let proto_nonlocal_names = Rc::clone(&proto.nonlocal_names);
        let class_docstring = proto.docstring.clone();
        let class_kwarg_names = proto.class_kwarg_names.clone();
        let mut class_cells = CellsBuf::with_capacity(proto.closure_capture_map.len());
        if !proto.closure_capture_map.is_empty() {
            let active_cells = cells.as_slice();
            for src in &proto.closure_capture_map {
                match *src {
                    crate::bytecode::CaptureSource::EnclosingCell(idx) => {
                        class_cells.push(active_cells[idx as usize].clone());
                    }
                }
            }
        }

        // PEP 560: resolve `__mro_entries__` on any non-class base before any
        // other base inspection.  `resolved_bases` is the flattened list that
        // drives the metaclass winner, the MRO, and `type.__new__`; `orig_bases`
        // is `Some` only when at least one base went through `__mro_entries__`,
        // in which case the new class records `__orig_bases__`.
        let (resolved_bases, orig_bases) =
            self.resolve_class_bases_mro_entries(regs, num_locals, bases_base, bases_n)?;

        // No explicit `metaclass=`, but a base may carry a custom metatype that
        // must drive class creation (CPython computes the "winner" metaclass as
        // the most-derived metatype of the bases).  Detect that here, before
        // running the body, and route through the full metaclass protocol
        // (`__prepare__` → body → `metaclass(name, bases, ns, **kw)`) so e.g.
        // `class Color(Enum)` invokes `EnumMeta.__new__`.  When every base is a
        // plain `type`-metatyped class (the common case), fall through to the
        // fast native build below.
        if let Some(winner) = self.inherited_metaclass_winner(&resolved_bases)? {
            let bases_tuple = Value::tuple(resolved_bases);
            let kwargs: ExpandedArgBuf = class_kwarg_names
                .iter()
                .take(kwarg_n as usize)
                .enumerate()
                .map(|(i, key)| {
                    let reg = (kwarg_base as usize + i) as crate::bytecode::Reg;
                    ExpandedCallArg {
                        name: Some(key.to_string()),
                        value: regs[reg as usize].clone(),
                    }
                })
                .collect();
            return self.make_class_via_metaclass(
                Value::py_class(winner),
                class_name,
                bases_tuple,
                kwargs,
                class_code,
                local_index,
                class_cells,
                proto_qualname,
                proto_global_names,
                proto_nonlocal_names,
                orig_bases,
                class_docstring,
            );
        }

        // Run the class body, collecting the attrs dict it stores.
        let ClassBodyExecution {
            mut attrs,
            class_env: class_env_rc,
            annotation_scopes,
            store_log: _,
        } = self.run_class_body(
            &class_code,
            &local_index,
            class_cells,
            &proto_qualname,
            proto_global_names,
            proto_nonlocal_names,
            false,
            None,
        )?;

        // Adjust the attrs dict per CPython's type_new rules, returning the
        // resolved __qualname__.
        // The body pre-seeds `__module__`; only a body that deleted it falls
        // back to the caller globals' `__name__` (`type_new_set_module`).
        let module = self.type_new_default_module(&attrs);
        let qualname = make_class_finalize_attrs(
            &mut attrs,
            proto_qualname,
            class_docstring.as_deref(),
            module,
        )?;
        if attrs.contains_key("__del__") {
            self.arm_finalizers();
        }

        // Resolve and validate the base classes (already `__mro_entries__`-
        // flattened above).
        let (base, extra_bases_vec) = self.make_class_resolve_bases(&resolved_bases)?;
        self.arm_finalizers_for_inherited_del(base.as_ref(), &extra_bases_vec);

        // PEP 560: when any base went through `__mro_entries__`, record the
        // *original* bases tuple in `__orig_bases__` (set before the class is
        // built so it is part of the namespace, matching CPython).
        if let Some(orig) = orig_bases {
            attrs.insert("__orig_bases__".to_string(), Value::tuple(orig));
        }

        let class_kwargs: ExpandedArgBuf = class_kwarg_names
            .iter()
            .take(kwarg_n as usize)
            .enumerate()
            .map(|(index, name)| {
                let reg = (kwarg_base as usize + index) as crate::bytecode::Reg;
                ExpandedCallArg {
                    name: Some(name.to_string()),
                    value: regs[reg as usize].clone(),
                }
            })
            .collect();
        if let Some(class) = self.try_build_builtin_class_adapter(
            &class_name,
            &attrs,
            base.as_ref(),
            &extra_bases_vec,
            &class_kwargs,
        )? {
            if let ValueKind::PyClass(class_ref) = class.kind() {
                Self::bind_class_annotation_owner(&annotation_scopes, class_ref);
            }
            return Ok(class);
        }

        make_class_check_slots_layout(&attrs, base.as_ref(), &extra_bases_vec)?;
        let slots = make_class_extract_slots(&mut attrs)?;
        let class = Rc::new(RefCell::new(PyClass {
            extra_bases: extra_bases_vec.clone(),
            slots,
            ..PyClass::new(class_name, qualname, base.clone(), attrs)
        }));
        // Classes can sit in cycles (`A.inst = A()`): register the class
        // with the cyclic collector (U14d).
        pyrust_core::gc_track(&class);
        install_slot_member_descriptors(&class);
        class_mro_items(&class).map(|_| ())?;

        // Register as a subclass of every base, and seed the __class__ cell.
        if let Some(ref b) = base {
            b.borrow()
                .subclasses
                .borrow_mut()
                .push(Rc::downgrade(&class));
        }
        for eb in &extra_bases_vec {
            eb.borrow()
                .subclasses
                .borrow_mut()
                .push(Rc::downgrade(&class));
        }
        class_env_rc
            .borrow_mut()
            .namespace_values_mut()
            .insert("__class__", Value::py_class(Rc::clone(&class)));
        Self::bind_class_annotation_owner(&annotation_scopes, &class);

        // PEP 487 hooks: __set_name__ on every descriptor, then
        // __init_subclass__ on the base.
        self.make_class_call_set_name(&class)?;
        self.make_class_call_init_subclass(&class, regs, kwarg_base, &class_kwarg_names)?;
        Ok(Value::py_class(class))
    }

    /// Construct a class through an explicit `metaclass=` (issue #2128/#2130).
    ///
    /// Mirrors CPython's `class` statement protocol for the metaclass path:
    ///   1. `ns = metaclass.__prepare__(name, bases, **kwds)`,
    ///   2. run the class body, collecting its assignments,
    ///   3. populate `ns` (`__module__`, `__qualname__`, then the body's
    ///      assignments in order) — going through `__setitem__` so a custom
    ///      recording mapping observes them,
    ///   4. `metaclass(name, bases_tuple, ns, **kwds)`.
    ///
    /// All class-creation hooks (`__set_name__`, `__init_subclass__`) then run
    /// once inside the metaclass call (`type.__new__` → `build_class_via_type`),
    /// not in this method.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn exec_make_class_meta(
        &mut self,
        code: &crate::bytecode::FnCode,
        regs: &RegSlice,
        cells: CellSlice,
        num_locals: crate::bytecode::Reg,
        proto_idx: u16,
        bases_base: crate::bytecode::Reg,
        bases_n: u32,
        name_idx: u16,
        kwarg_base: crate::bytecode::Reg,
        kwarg_n: u32,
        meta_reg: crate::bytecode::Reg,
    ) -> Result<Value> {
        let class_name = code
            .names
            .get(name_idx as usize)
            .ok_or_else(|| {
                PyError::runtime(format!(
                    "bytecode error: name index {} out of range (pool size {})",
                    name_idx,
                    code.names.len()
                ))
            })?
            .to_string();
        let proto = code.fn_protos.get(proto_idx as usize).ok_or_else(|| {
            PyError::runtime(format!(
                "bytecode error: fn_proto index {} out of range (pool size {})",
                proto_idx,
                code.fn_protos.len()
            ))
        })?;
        let class_code = Rc::clone(&proto.code);
        let local_index = Rc::clone(&proto.local_index);
        // Classes (one per `def`) take an owned `String`; the `Rc<str>` sharing
        // of #2256 targets the many-closures-per-def case, not class objects.
        let proto_qualname = proto.qualname.to_string();
        let proto_global_names = Rc::clone(&proto.global_names);
        let proto_nonlocal_names = Rc::clone(&proto.nonlocal_names);
        let class_docstring = proto.docstring.clone();
        let class_kwarg_names = proto.class_kwarg_names.clone();
        let mut class_cells = CellsBuf::with_capacity(proto.closure_capture_map.len());
        if !proto.closure_capture_map.is_empty() {
            let active_cells = cells.as_slice();
            for src in &proto.closure_capture_map {
                match *src {
                    crate::bytecode::CaptureSource::EnclosingCell(idx) => {
                        class_cells.push(active_cells[idx as usize].clone());
                    }
                }
            }
        }

        let metaclass = vm_read(regs, meta_reg, num_locals)?;

        // PEP 560: resolve `__mro_entries__` on any non-class base before the
        // metaclass protocol runs (CPython's `__build_class__` resolves bases
        // for every class statement, including those with an explicit
        // `metaclass=`).  The resolved tuple drives `__prepare__` and the
        // metaclass call; `orig_bases` is `Some` only when a base was
        // substituted, recording `__orig_bases__` in the namespace.
        let (resolved_bases, orig_bases) =
            self.resolve_class_bases_mro_entries(regs, num_locals, bases_base, bases_n)?;

        // CPython `__build_class__`: when the explicit metaclass is a `type`
        // (i.e. a `PyClass`), compute the most-derived metaclass across it and
        // all resolved bases BEFORE `__prepare__` and before running the body.
        // This both selects a more-derived base metaclass for `__prepare__` and
        // raises metaclass conflicts before any side effects run.
        let metaclass = if let ValueKind::PyClass(meta_cls) = metaclass.kind() {
            let mut winner = Rc::clone(meta_cls);
            for base_val in &resolved_bases {
                if let ValueKind::PyClass(base_cls) = base_val.kind() {
                    let base_meta = metaclass_of(base_cls);
                    if class_is_subclass_of(&base_meta, &winner) {
                        winner = base_meta;
                    } else if !class_is_subclass_of(&winner, &base_meta) {
                        return Err(pyrust_core::type_err!(
                            "metaclass conflict: the metaclass of a derived class \
                             must be a (non-strict) subclass of the metaclasses of \
                             all its bases"
                        ));
                    }
                }
            }
            Value::py_class(winner)
        } else {
            metaclass
        };
        let bases_tuple = Value::tuple(resolved_bases);

        // Assemble the class keyword arguments (everything except `metaclass`,
        // which is not part of `keywords`).  Forwarded to both __prepare__ and
        // the metaclass call.
        let kwargs: ExpandedArgBuf = class_kwarg_names
            .iter()
            .take(kwarg_n as usize)
            .enumerate()
            .map(|(i, key)| {
                let reg = (kwarg_base as usize + i) as crate::bytecode::Reg;
                ExpandedCallArg {
                    name: Some(key.to_string()),
                    value: regs[reg as usize].clone(),
                }
            })
            .collect();

        self.make_class_via_metaclass(
            metaclass,
            class_name,
            bases_tuple,
            kwargs,
            class_code,
            local_index,
            class_cells,
            proto_qualname,
            proto_global_names,
            proto_nonlocal_names,
            orig_bases,
            class_docstring,
        )
    }
}
