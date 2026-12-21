impl Interpreter {
    /// Core of the explicit-metaclass class-creation protocol, shared by the
    /// `metaclass=` keyword path (`exec_make_class_meta`) and the
    /// inherited-metaclass path (`exec_make_class`, when a base carries a custom
    /// metatype).  Given an already-resolved metaclass value, this runs
    /// CPython's `__prepare__` → run body → `metaclass(name, bases, ns, **kw)`
    /// sequence so all class-creation hooks fire once inside the metaclass call.
    #[allow(clippy::too_many_arguments)]
    fn make_class_via_metaclass(
        &mut self,
        metaclass: Value,
        class_name: String,
        bases_tuple: Value,
        kwargs: ExpandedArgBuf,
        class_code: Rc<crate::bytecode::FnCode>,
        local_index: Rc<HashMap<String, crate::bytecode::Reg>>,
        class_cells: CellsBuf,
        proto_qualname: String,
        proto_global_names: Rc<HashSet<String>>,
        proto_nonlocal_names: Rc<HashSet<String>>,
        orig_bases: Option<Vec<Value>>,
        class_docstring: Option<String>,
    ) -> Result<Value> {
        // 1. ns = metaclass.__prepare__(name, bases, **kwds).  __prepare__ is a
        //    classmethod resolved via the metaclass; `type.__prepare__` returns
        //    a fresh dict, so a metaclass without an override still gets a dict.
        //    A non-class callable metaclass (e.g. a plain function) has no
        //    `__prepare__` attribute at all — CPython falls back to a plain dict
        //    in that case (PEP 3115), so swallow the AttributeError here.
        let namespace = match self.get_attr(&metaclass, "__prepare__") {
            Ok(prepare_fn) => {
                let mut prepare_args: ExpandedArgBuf = smallvec![
                    ExpandedCallArg {
                        name: None,
                        value: Value::string(class_name.clone())
                    },
                    ExpandedCallArg {
                        name: None,
                        value: bases_tuple.clone()
                    },
                ];
                prepare_args.extend(kwargs.iter().cloned());
                self.call_function_expanded(prepare_fn, &prepare_args)?
            }
            Err(ref e) if e.class_name_is("AttributeError") => Value::dict(PyDict::default()),
            Err(e) => return Err(e),
        };

        // 2. Run the class body.  When `__prepare__` returned a custom mapping
        //    (not an exact `dict`), pre-populate `__module__`, `__qualname__`,
        //    and any class docstring first and forward every `RecordClassStore`
        //    / `RecordClassDel` live into `namespace` so side effects and
        //    exceptions interleave with the body in exact CPython order.
        let is_custom_namespace = !namespace.is_dict();
        if is_custom_namespace {
            let module_name = self.class_body_module_value()?;
            self.namespace_set_item(&namespace, "__module__", module_name)?;
            self.namespace_set_item(
                &namespace,
                "__qualname__",
                Value::string(proto_qualname.clone()),
            )?;
            if let Some(ref doc) = class_docstring {
                self.namespace_set_item(&namespace, "__doc__", Value::string(doc.clone()))?;
            }
        }
        let ClassBodyExecution {
            attrs,
            class_env: class_env_rc,
            annotation_scopes,
            store_log,
        } = self.run_class_body(
            &class_code,
            &local_index,
            class_cells,
            &proto_qualname,
            proto_global_names,
            proto_nonlocal_names,
            false,
            is_custom_namespace.then(|| namespace.clone()),
        )?;

        // 3. Populate a plain-dict namespace in CPython's order (`__module__`,
        //    `__qualname__`, `__doc__`, then body assignments). For a custom
        //    mapping, body stores/deletions already ran live; only sync a
        //    pre-seeded `__annotations__` dict if the body populated it
        //    without assigning `__annotations__` directly.
        if is_custom_namespace {
            if let Some(ann) = attrs.get("__annotations__") {
                let already_present = self
                    .call_method_if_present(
                        &namespace,
                        "__contains__",
                        Value::string("__annotations__"),
                    )
                    .unwrap_or(false);
                if !already_present {
                    self.namespace_set_item(&namespace, "__annotations__", ann.clone())?;
                }
            }
        } else {
            if let Some(module_val) = attrs.get("__module__") {
                self.namespace_set_item(&namespace, "__module__", module_val.clone())?;
            }
            self.namespace_set_item(&namespace, "__qualname__", Value::string(proto_qualname))?;
            // The docstring is the body's first assignment in CPython
            // (`__doc__ = '...'`), so the namespace sees it before the members.
            if let Some(doc) = class_docstring {
                self.namespace_set_item(&namespace, "__doc__", Value::string(doc))?;
            }
            match store_log.filter(|log| log_rebinds_a_name(log)) {
                Some(log) => {
                    let mut replayed: HashSet<&str> = HashSet::new();
                    for (k, v) in &log {
                        if matches!(k.as_str(), "__module__" | "__qualname__") {
                            continue;
                        }
                        replayed.insert(k.as_str());
                        match v {
                            Some(v) => self.namespace_set_item(&namespace, k, v.clone())?,
                            None => self.namespace_del_item(&namespace, k)?,
                        }
                    }
                    for (k, v) in &attrs {
                        if k == "__module__" || replayed.contains(k.as_str()) {
                            continue;
                        }
                        self.namespace_set_item(&namespace, k, v.clone())?;
                    }
                }
                None => {
                    for (k, v) in &attrs {
                        if k == "__module__" {
                            continue;
                        }
                        self.namespace_set_item(&namespace, k, v.clone())?;
                    }
                }
            }
        }

        // PEP 560: when any base went through `__mro_entries__`, record the
        // *original* bases tuple in `__orig_bases__` so the metaclass sees it in
        // the namespace (CPython sets it in `__build_class__` before the
        // metaclass call).
        if let Some(orig) = orig_bases {
            self.namespace_set_item(&namespace, "__orig_bases__", Value::tuple(orig))?;
        }
        Self::bind_class_annotation_mapping(&annotation_scopes, &namespace);

        // CPython `__build_class__` / PEP 3135: when any method or nested
        // function inside the class body references `super` or `__class__`,
        // inject an empty cell under `__classcell__` so `type.__new__` populates
        // it BEFORE `__set_name__`, `__init_subclass__`, and `meta.__init__`,
        // and verify afterwards that the cell was set to the returned class.
        let class_cell = if class_body_needs_classcell(&class_code) {
            let slot = pyrust_core::CellSlot::new_empty();
            let cell_val = Self::make_class_cell_value(slot.clone());
            self.namespace_set_item(&namespace, "__classcell__", cell_val)?;
            self.cold
                .pending_class_cells
                .push((slot.clone(), Rc::clone(&class_env_rc)));
            Some(slot)
        } else {
            None
        };

        // 4. metaclass(name, bases_tuple, namespace, **kwds).
        let mut call_args: ExpandedArgBuf = smallvec![
            ExpandedCallArg {
                name: None,
                value: Value::string(class_name.clone())
            },
            ExpandedCallArg {
                name: None,
                value: bases_tuple
            },
            ExpandedCallArg {
                name: None,
                value: namespace
            },
        ];
        call_args.extend(kwargs);
        let call_result = self.call_function_expanded(metaclass, &call_args);
        if class_cell.is_some() {
            self.cold.pending_class_cells.pop();
        }
        let result = call_result?;

        if let Some(slot) = class_cell {
            match slot.get() {
                Some(bound) => {
                    if !bound.is_identical_to(&result) {
                        let bound_repr = crate::interpreter::render_value_repr(self, &bound)?;
                        let result_repr = crate::interpreter::render_value_repr(self, &result)?;
                        return Err(pyrust_core::type_err!(
                            "__class__ set to {bound_repr} defining '{class_name}' as {result_repr}"
                        ));
                    }
                    class_env_rc
                        .borrow_mut()
                        .namespace_values_mut()
                        .insert("__class__", bound);
                }
                None => {
                    if matches!(result.kind(), ValueKind::PyClass(_)) {
                        let result_repr = crate::interpreter::render_value_repr(self, &result)?;
                        return Err(PyError::runtime(format!(
                            "__class__ not set defining '{class_name}' as {result_repr}. \
                             Was __classcell__ propagated to type.__new__?"
                        )));
                    }
                }
            }
        } else {
            class_env_rc
                .borrow_mut()
                .namespace_values_mut()
                .insert("__class__", result.clone());
        }

        if let ValueKind::PyClass(class) = result.kind() {
            Self::bind_class_annotation_owner(&annotation_scopes, class);
        }
        Ok(result)
    }

    /// Query `key in ns` on a custom mapping namespace, returning `None` if
    /// lookup fails.
    fn call_method_if_present(&mut self, ns: &Value, method: &str, arg: Value) -> Option<bool> {
        let m = self.get_attr(ns, method).ok()?;
        let res = self
            .call_function_expanded(
                m,
                &[ExpandedCallArg {
                    name: None,
                    value: arg,
                }],
            )
            .ok()?;
        Some(self.truthy_value(&res).unwrap_or(false))
    }

    /// `del ns[key]` on a class-body namespace mapping returned by
    /// `__prepare__`, through the full subscript-deletion protocol so a
    /// custom mapping's `__delitem__` observes it.
    fn namespace_del_item(&mut self, ns: &Value, key: &str) -> Result<()> {
        let mut scratch = [ns.clone(), Value::string(key)];
        // SAFETY: `scratch` outlives the call and nothing else aliases it;
        // `exec_delete_item` only reads registers 0 (object) and 1 (key).
        let mut regs = unsafe { RegSlice::from_raw(scratch.as_mut_ptr(), scratch.len()) };
        self.exec_delete_item(&mut regs, 0, 0, 1)
    }

    /// Set `ns[key] = value` on a class-body namespace mapping returned by
    /// `__prepare__`.  Fast-paths a plain `dict`; otherwise dispatches to the
    /// mapping's `__setitem__` so a custom recording namespace observes the
    /// assignment (issue #2128).
    fn namespace_set_item(&mut self, ns: &Value, key: &str, value: Value) -> Result<()> {
        if ns.is_dict() {
            ns.dict_insert(PyKey::str_from(key), value)?;
            return Ok(());
        }
        let ValueKind::PyInstance(inst) = ns.kind() else {
            // BuiltinObject mappings without a user __setitem__ fall back to a
            // direct dict_insert when they expose one; otherwise this is a
            // namespace type we do not support — report it like CPython.
            if ns.dict_insert(PyKey::str_from(key), value.clone()).is_ok() {
                return Ok(());
            }
            let tname = pyrust_core::builtin_type_name(ns);
            return Err(pyrust_core::type_err!(
                "'{tname}' object does not support item assignment"
            ));
        };
        let class = Rc::clone(&inst.borrow().class);
        let Some(method_val) = lookup_class_attr(&class, "__setitem__") else {
            let class_name = class.borrow().name.clone();
            return Err(pyrust_core::type_err!(
                "'{class_name}' object does not support item assignment"
            ));
        };
        invoke_class_method(
            self,
            method_val,
            ns.clone(),
            &[
                ExpandedCallArg {
                    name: None,
                    value: Value::string(key),
                },
                ExpandedCallArg { name: None, value },
            ],
        )?;
        Ok(())
    }

    /// Run a class body and return its assembled attrs dict plus the class env
    /// (so the caller can seed `__class__` after the class object exists).
    /// `log_stores` also records every store in execution order
    /// ([`ClassBodyExecution::store_log`]).
    #[allow(clippy::too_many_arguments)]
    fn run_class_body(
        &mut self,
        class_code: &Rc<crate::bytecode::FnCode>,
        local_index: &Rc<HashMap<String, crate::bytecode::Reg>>,
        class_cells: CellsBuf,
        proto_qualname: &str,
        proto_global_names: Rc<HashSet<String>>,
        proto_nonlocal_names: Rc<HashSet<String>>,
        log_stores: bool,
        prepared_namespace: Option<Value>,
    ) -> Result<ClassBodyExecution> {
        let num_class_regs = class_code.num_regs as usize;
        let mut class_regs: RegsBuf = smallvec![Value::unset(); num_class_regs];
        // CPython pre-injects __qualname__ / __module__ / __annotations__ into
        // the class namespace before the body runs; seed those register slots.
        let qualname_slot = local_index.get("__qualname__").copied();
        let module_slot = local_index.get("__module__").copied();
        let annotations_slot = local_index.get("__annotations__").copied();
        seed_class_reg(&mut class_regs, qualname_slot, || {
            Value::string(proto_qualname)
        });
        // CPython sets the class body's pre-injected `__module__` to the value
        // of the global `__name__` (the compiler emits `__module__ = __name__`).
        // Resolve it from the defining globals so classes defined inside
        // dynamically exec'd Python source (e.g. `exec(code, ns)`) report the
        // correct module (`decimal`, …) rather than `__main__` (issue #2801),
        // verbatim and never from an enclosing class body or `exec` locals
        // (#4039).
        let module_name = self.class_body_module_value()?;
        seed_class_reg(&mut class_regs, module_slot, || module_name.clone());
        seed_class_reg(&mut class_regs, annotations_slot, || {
            Value::dict(PyDict::default())
        });
        // __module__ and __annotations__ always flow into the attrs dict;
        // __qualname__ is intercepted in get_attr (issue #553) so it is not
        // pre-ordered here.
        let mut pre_order: Vec<crate::bytecode::Reg> = Vec::new();
        pre_order.extend(module_slot);
        pre_order.extend(annotations_slot);
        self.cold.class_store_order.push(pre_order);
        let has_type_alias = class_code
            .insns
            .iter()
            .any(|insn| matches!(insn, crate::bytecode::Insn::MakeTypeAlias(..)));
        let class_display_name: std::sync::Arc<str> =
            std::sync::Arc::from(proto_qualname.rsplit('.').next().unwrap_or(proto_qualname));
        self.push_class_annotation_scopes(
            local_index,
            num_class_regs,
            has_type_alias,
            qualname_slot,
            class_display_name.clone(),
            class_code.filename.clone(),
            log_stores,
            prepared_namespace,
        );

        // Push a class env so methods capture __class__ (zero-arg super), and a
        // Class frame view so locals() inside the body sees the namespace.
        let class_env = self.alloc_env(Some(Rc::clone(&self.env)));
        {
            let mut e = class_env.borrow_mut();
            e.global_names = proto_global_names;
            e.nonlocal_names = proto_nonlocal_names;
        }
        let class_env_rc = Rc::clone(&class_env);
        let previous_env = std::mem::replace(&mut self.env, class_env);
        let class_regs_ptr = unsafe { std::ptr::NonNull::new_unchecked(class_regs.as_mut_ptr()) };
        let class_regs_len = class_regs.len();
        let class_cells_slice = CellSlice::from_slice(&class_cells);
        // SAFETY: SmallVec/Vec allocation is always non-null.  `class_regs`
        // lives on this stack frame for the full duration of `run_bytecode`;
        // the view is popped before `class_regs` / `class_cells` are dropped.
        self.vm_frame_views.push(VmFrameView::class_frame(
            class_regs_ptr,
            class_regs_len,
            class_cells_slice,
            Rc::clone(local_index),
        ));
        // SAFETY: class_regs_ptr is valid for class_regs_len Values for the
        // lifetime of class_regs.  No &mut [Value] referencing class_regs is
        // held while the dispatch loop runs (issue #547, PR #646).
        let class_regs_slice =
            unsafe { RegSlice::from_raw(class_regs_ptr.as_ptr(), class_regs_len) };
        let body_result = if self.vm_hooks_flags & super::execution::VM_HOOK_MONITOR != 0 {
            // `sys.monitoring` reports a class body like any other code
            // object (issue #3859).
            self.run_class_body_monitored(class_code, class_regs_slice, class_cells_slice)
        } else {
            self.run_bytecode_with_cells(class_code, class_regs_slice, class_cells_slice)
        };
        if body_result.is_err() {
            let tb_lineno = match pyrust_core::get_current_vm_line() {
                0 => None,
                n => Some(n),
            };
            let (tb_locals, tb_frame) = self.capture_unwinding_traceback_frame(tb_lineno);
            pyrust_core::record_traceback_frame(pyrust_core::FrameInfo {
                filename: class_code.filename.clone(),
                lineno: tb_lineno,
                first_lineno: class_code.first_lineno,
                source_line: None,
                funcname: class_display_name,
                globals: Some(pyrust_core::FrameGlobals::for_environment(&class_env_rc)),
                col_span: pyrust_core::get_current_vm_col_span(),
                locals: tb_locals,
                frame: tb_frame,
            });
        }
        // Always pop both stacks, even on error, to keep them balanced.
        self.detach_vm_frame_view();
        self.env = previous_env;
        self.free_env(class_env_rc.clone());
        let store_order = self
            .cold
            .class_store_order
            .pop()
            .expect("class_store_order stack popped to empty");
        let (annotation_scopes, live_namespace, store_log) = self.pop_class_annotation_scopes();
        if let Err(err) = body_result {
            drop(class_regs);
            self.finish_pop_vm_frame_view();
            return Err(err);
        }

        let attrs = live_namespace.as_ref().map_or_else(
            || collect_class_attrs(local_index, &class_regs, store_order, num_class_regs),
            collect_live_class_attrs,
        );
        drop(class_regs);
        self.finish_pop_vm_frame_view();
        let store_log = store_log.map(|log| {
            let mut slot_to_name: Vec<Option<&String>> = vec![None; num_class_regs];
            for (name, &slot) in local_index.iter() {
                if let Some(target) = slot_to_name.get_mut(slot as usize) {
                    *target = Some(name);
                }
            }
            log.into_iter()
                .filter_map(|(slot, value)| {
                    slot_to_name
                        .get(slot as usize)
                        .copied()
                        .flatten()
                        .map(|name| (name.clone(), value))
                })
                .collect()
        });
        Ok(ClassBodyExecution {
            attrs,
            class_env: class_env_rc,
            annotation_scopes,
            store_log,
        })
    }
}

/// Whether a class-body store log binds some name more than once or deletes
/// one — the only cases where replaying it differs from the final namespace.
fn log_rebinds_a_name(log: &[(String, Option<Value>)]) -> bool {
    let mut seen: HashSet<&str> = HashSet::with_capacity(log.len());
    log.iter()
        .any(|(name, value)| value.is_none() || !seen.insert(name.as_str()))
}

/// Convert a materialized class-frame namespace into the runtime's string-keyed
/// class attrs while preserving the live dict's insertion order.
fn collect_live_class_attrs(namespace: &Value) -> IndexMap<String, Value> {
    namespace
        .dict_with(|dict| {
            dict.iter()
                .filter_map(|(key, value)| match key {
                    PyKey::Str(name) => name.as_str().map(|name| (name.to_string(), value.clone())),
                    _ => None,
                })
                .collect()
        })
        .expect("live class namespace is a dict")
}

/// Whether any non-nested-class function compiled inside `class_code`
/// references `super` or `__class__` as a name (CPython's `ste_needs_class_closure`).
fn class_body_needs_classcell(class_code: &crate::bytecode::FnCode) -> bool {
    let mut nested_class_protos: HashSet<u16> = HashSet::new();
    for desc in &class_code.descs {
        if let crate::bytecode::InsnDesc::MakeClass(mc) = desc {
            nested_class_protos.insert(mc.proto_idx);
        }
    }
    fn fn_code_references_classcell(code: &crate::bytecode::FnCode) -> bool {
        let mut nested_classes: HashSet<u16> = HashSet::new();
        for desc in &code.descs {
            if let crate::bytecode::InsnDesc::MakeClass(mc) = desc {
                nested_classes.insert(mc.proto_idx);
            }
        }
        for insn in &code.insns {
            match insn {
                crate::bytecode::Insn::LoadGlobal(_, idx)
                | crate::bytecode::Insn::LoadClassName(_, _, idx) => {
                    if let Some(name) = code.names.get(*idx as usize)
                        && matches!(name.as_str(), "super" | "__class__")
                    {
                        return true;
                    }
                }
                crate::bytecode::Insn::LoadSuperMethod { .. }
                | crate::bytecode::Insn::CallSuperMethod(_) => return true,
                _ => {}
            }
        }
        for (i, proto) in code.fn_protos.iter().enumerate() {
            if nested_classes.contains(&(i as u16)) {
                continue;
            }
            if fn_code_references_classcell(&proto.code) {
                return true;
            }
        }
        false
    }
    for (i, proto) in class_code.fn_protos.iter().enumerate() {
        if nested_class_protos.contains(&(i as u16)) {
            continue;
        }
        if fn_code_references_classcell(&proto.code) {
            return true;
        }
    }
    false
}
