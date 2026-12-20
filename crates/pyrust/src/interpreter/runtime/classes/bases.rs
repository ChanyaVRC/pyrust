impl Interpreter {
    /// PEP 560: resolve `__mro_entries__` on non-class bases.
    ///
    /// Reads the raw base values from `R[bases_base .. bases_base+bases_n]` and,
    /// for any entry that is not a class, looks up `__mro_entries__` via
    /// a regular attribute access (CPython's `_PyObject_LookupAttr`, so instance
    /// attributes and `__getattr__` are honored — not just the type slot) and
    /// calls `entry.__mro_entries__(orig_bases)` with the *full* original bases
    /// tuple.  The returned tuple is flattened into the resolved bases.  Entries
    /// whose `__mro_entries__` lookup raises `AttributeError` are passed through
    /// unchanged so the downstream resolver still produces the proper "class
    /// base must be a class" error for genuine non-class bases.
    ///
    /// Returns `(resolved_bases, orig_bases)` where `orig_bases` is `Some` only
    /// when at least one base went through `__mro_entries__`, in which case the
    /// created class records the original bases tuple in `__orig_bases__`.
    fn resolve_class_bases_mro_entries(
        &mut self,
        regs: &RegSlice,
        num_locals: crate::bytecode::Reg,
        bases_base: crate::bytecode::Reg,
        bases_n: u32,
    ) -> Result<(Vec<Value>, Option<Vec<Value>>)> {
        // Read the raw bases first.
        let mut raw: Vec<Value> = Vec::with_capacity(bases_n as usize);
        for i in 0..bases_n as usize {
            let reg = (bases_base as usize + i) as crate::bytecode::Reg;
            raw.push(vm_read(regs, reg, num_locals)?);
        }
        self.resolve_values_mro_entries(raw)
    }

    /// Resolve `__mro_entries__` on an already-materialized `Vec<Value>` of
    /// class bases (shared by `class` statements and `builtins.__build_class__`).
    pub(crate) fn resolve_values_mro_entries(
        &mut self,
        raw: Vec<Value>,
    ) -> Result<(Vec<Value>, Option<Vec<Value>>)> {
        // Fast path: every entry is already a class.
        let needs_mro_entries = raw
            .iter()
            .any(|base| !matches!(base.kind(), ValueKind::PyClass(_)));
        if !needs_mro_entries {
            return Ok((raw, None));
        }

        let orig_bases_tuple = Value::tuple(raw.clone());
        let mut resolved: Vec<Value> = Vec::with_capacity(raw.len());
        let mut used_mro_entries = false;
        for base in &raw {
            if matches!(base.kind(), ValueKind::PyClass(_)) {
                resolved.push(base.clone());
                continue;
            }
            // Non-class base: look up `__mro_entries__` via a regular attribute
            // access (CPython does `_PyObject_LookupAttr(base, ...)`), so that
            // instance attributes and `__getattr__`-served values are honored,
            // not only the type slot.  The lookup already binds any descriptor
            // (a class-method `__mro_entries__` comes back as a bound method),
            // so the result is called directly with just the original bases.
            let mro_entries_fn = match self.get_attr(base, "__mro_entries__") {
                Ok(f) => f,
                Err(ref e) if e.class_name_is("AttributeError") => {
                    // No `__mro_entries__`: pass through so the resolver raises
                    // the proper "class base must be a class" error.
                    resolved.push(base.clone());
                    continue;
                }
                Err(e) => return Err(e),
            };
            let result = self.call_function_expanded(
                mro_entries_fn,
                &[ExpandedCallArg {
                    name: None,
                    value: orig_bases_tuple.clone(),
                }],
            )?;
            let ValueKind::Tuple(entries) = result.kind() else {
                return Err(pyrust_core::type_err!(
                    "__mro_entries__ must return a tuple"
                ));
            };
            resolved.extend(entries.iter().cloned());
            used_mro_entries = true;
        }

        let orig = if used_mro_entries { Some(raw) } else { None };
        Ok((resolved, orig))
    }

    /// Compute the metaclass "winner" inherited from the bases for a `class`
    /// statement with no explicit `metaclass=`.  CPython picks the most-derived
    /// metatype among the bases (`type` is the floor).  Returns `Some(winner)`
    /// only when the winner is a *custom* metaclass (something other than the
    /// built-in `type` singleton), in which case `exec_make_class` must route
    /// through the full metaclass protocol so the custom `__new__` / `__prepare__`
    /// run.  Returns `None` when every base is plain-`type`-metatyped (the common
    /// case), keeping the native fast build.  A bases pair whose metatypes are
    /// unrelated is a metaclass conflict, matching CPython.
    fn inherited_metaclass_winner(
        &mut self,
        bases: &[Value],
    ) -> Result<Option<Rc<RefCell<PyClass>>>> {
        let mut winner: Option<Rc<RefCell<PyClass>>> = None;
        for base_val in bases {
            let ValueKind::PyClass(c) = base_val.kind() else {
                continue;
            };
            let meta = metaclass_of(c);
            // Skip the default `type` metatype — it never beats a custom winner.
            if Rc::ptr_eq(&meta, &type_class_singleton()) {
                continue;
            }
            match &winner {
                None => winner = Some(meta),
                Some(cur) => {
                    if class_is_subclass_of(&meta, cur) {
                        winner = Some(meta);
                    } else if !class_is_subclass_of(cur, &meta) {
                        return Err(pyrust_core::type_err!(
                            "metaclass conflict: the metaclass of a derived class \
                             must be a (non-strict) subclass of the metaclasses of \
                             all its bases"
                        ));
                    }
                }
            }
        }
        Ok(winner)
    }

    /// Resolve the (already `__mro_entries__`-flattened) base values into
    /// (primary, extras), rejecting non-class and non-subclassable bases, and
    /// incompatible layouts.
    fn make_class_resolve_bases(&mut self, bases: &[Value]) -> Result<ResolvedBases> {
        let mut classes: Vec<Rc<RefCell<PyClass>>> = Vec::with_capacity(bases.len());
        for base_val in bases {
            let ValueKind::PyClass(c) = base_val.kind() else {
                return Err(PyError::runtime("class base must be a class".to_string()));
            };
            let cls = Rc::clone(c);
            if let Some(tname) = crate::interpreter::non_subclassable_builtin_name(&cls) {
                return Err(pyrust_core::type_err!(
                    "type '{tname}' is not an acceptable base type"
                ));
            }
            classes.push(cls);
        }
        // CPython's `type_new` rejects a base listed twice before any layout
        // or MRO work (`duplicate base class A`).
        for (index, class) in classes.iter().enumerate() {
            if classes[..index].iter().any(|seen| Rc::ptr_eq(seen, class)) {
                return Err(pyrust_core::type_err!(
                    "duplicate base class {}",
                    class.borrow().name
                ));
            }
        }
        // CPython's `best_base` layout check (issue #1677 for C types,
        // issue #2109 for user `__slots__`): two bases whose instance layouts
        // (solid bases) are unrelated cannot be combined.
        if crate::interpreter::bases_have_layout_conflict(&classes) {
            return Err(pyrust_core::type_err!(
                "multiple bases have instance lay-out conflict"
            ));
        }
        let mut iter = classes.into_iter();
        let base = iter.next();
        Ok((base, iter.collect()))
    }

    /// PEP 487 / CPython type_new_set_names: call `__set_name__(cls, name)` on
    /// every namespace value whose *type* defines it.
    fn make_class_call_set_name(&mut self, class: &Rc<RefCell<PyClass>>) -> Result<()> {
        let cls_val = Value::py_class(Rc::clone(class));
        let attrs_snapshot: Vec<(String, Value)> = class
            .borrow()
            .attrs
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        for (attr_name, attr_val) in &attrs_snapshot {
            let hook_args = [
                ExpandedCallArg {
                    name: None,
                    value: cls_val.clone(),
                },
                ExpandedCallArg {
                    name: None,
                    value: Value::string(attr_name.clone()),
                },
            ];
            let hook_result = if let ValueKind::PyInstance(instance) = attr_val.kind() {
                let instance_class = Rc::clone(&instance.borrow().class);
                let Some(set_name) = lookup_class_attr(&instance_class, "__set_name__") else {
                    continue;
                };
                invoke_class_method(self, set_name, attr_val.clone(), &hook_args)
            } else if let ValueKind::PyClass(attr_cls) = attr_val.kind() {
                // CPython `type_new_set_names` looks up `__set_name__` on
                // `Py_TYPE(value)` — for a nested class attribute, that is its
                // metaclass, NEVER the nested class's own `__set_name__`.
                let meta = metaclass_of(attr_cls);
                let Some(set_name) = lookup_class_attr(&meta, "__set_name__") else {
                    continue;
                };
                invoke_class_method(self, set_name, attr_val.clone(), &hook_args)
            } else {
                let set_name = match self.get_attr(attr_val, "__set_name__") {
                    Ok(set_name) => set_name,
                    Err(error) if error.class_name_is("AttributeError") => continue,
                    Err(error) => return Err(error),
                };
                self.call_function_expanded(set_name, &hook_args)
            };
            if let Err(e) = hook_result {
                // CPython type_new_set_names appends a note to the propagated
                // exception naming the descriptor, attribute, and owning class:
                //   "Error calling __set_name__ on 'D' instance 'd' in 'C'"
                // (3.12 re-raises the original exception with the note rather
                // than wrapping it in RuntimeError).
                let descriptor_type = value_type_name_str(attr_val);
                let owner_name = class.borrow().name.clone();
                let note = format!(
                    "Error calling __set_name__ on '{descriptor_type}' instance '{attr_name}' in '{owner_name}'"
                );
                let exc_val = self.materialize_pyerror(e)?;
                // Append `note` to the exception's `__notes__` list (PEP 678),
                // mirroring `BaseException.add_note`.
                if let ValueKind::PyInstance(exc_inst) = exc_val.kind() {
                    {
                        let mut inst = exc_inst.borrow_mut();
                        if !inst.attrs.contains_key("__notes__") {
                            inst.attrs.insert("__notes__", Value::list(vec![]));
                        }
                    };
                    if let Some(notes) = exc_inst.borrow().attrs.get_cloned("__notes__") {
                        let _ = notes.list_push(Value::string(note));
                    }
                }
                return Err(PyError::raised(exc_val));
            }
        }
        Ok(())
    }

    /// PEP 487 / CPython type_new_init_subclass: call `base.__init_subclass__`
    /// with the class keyword arguments after the class is fully constructed.
    fn make_class_call_init_subclass(
        &mut self,
        class: &Rc<RefCell<PyClass>>,
        regs: &RegSlice,
        kwarg_base: crate::bytecode::Reg,
        class_kwarg_names: &[pyrust_core::Symbol],
    ) -> Result<()> {
        let kwarg_args: ExpandedArgBuf = class_kwarg_names
            .iter()
            .enumerate()
            .map(|(i, key)| {
                let reg = (kwarg_base as usize + i) as crate::bytecode::Reg;
                ExpandedCallArg {
                    name: Some(key.to_string()),
                    value: regs[reg as usize].clone(),
                }
            })
            .collect();
        self.make_class_call_init_subclass_with_kwargs(class, &kwarg_args)
    }

    /// Core of PEP 487 `__init_subclass__` dispatch shared by the `class`
    /// statement (`make_class_call_init_subclass`) and the `type()` /
    /// `type.__new__` constructor path: looks up `base.__init_subclass__` and
    /// invokes it with the already-assembled keyword arguments.
    fn make_class_call_init_subclass_with_kwargs(
        &mut self,
        class: &Rc<RefCell<PyClass>>,
        kwarg_args: &[ExpandedCallArg],
    ) -> Result<()> {
        // CPython runs `Generic.__init_subclass__` as part of this step; it
        // records `__parameters__` from `__orig_bases__` (issue #3326).
        if let Some(hook) = GENERIC_SUBCLASS_HOOK.get() {
            hook(self, class)?;
        }
        // CPython calls `super(cls, cls).__init_subclass__`: the first class
        // after `cls` in its MRO that defines the hook.  With a single base
        // that is exactly the base chain; with several bases a later base can
        // precede the primary base's ancestors (`class C(Mixin, Template)`).
        let has_extra_bases = !class.borrow().extra_bases.is_empty();
        let method_val = if has_extra_bases {
            crate::interpreter::c3_linearize_classes(class)
                .into_iter()
                .skip(1)
                .find_map(|ancestor| ancestor.borrow().attrs.get("__init_subclass__").cloned())
        } else {
            let lookup_base = class
                .borrow()
                .base
                .clone()
                .unwrap_or_else(object_class_singleton);
            lookup_class_attr(&lookup_base, "__init_subclass__")
        };
        let Some(method_val) = method_val else {
            return Ok(());
        };
        let new_cls = Value::py_class(Rc::clone(class));
        invoke_class_method(self, method_val, new_cls, kwarg_args)?;
        Ok(())
    }

    /// CPython 3.12: `builtins.__build_class__(func, name, /, *bases, metaclass=None, **kwds)`.
    pub(crate) fn builtin_build_class(&mut self, args: &[ExpandedCallArg]) -> Result<Value> {
        let mut positional: Vec<Value> = Vec::new();
        let mut explicit_metaclass: Option<Value> = None;
        let mut kwds: ExpandedArgBuf = ExpandedArgBuf::new();
        for arg in args {
            match arg.name.as_deref() {
                None => positional.push(arg.value.clone()),
                Some("metaclass") => {
                    if explicit_metaclass.is_some() {
                        return Err(pyrust_core::type_err!(
                            "__build_class__() got multiple values for keyword argument 'metaclass'"
                        ));
                    }
                    explicit_metaclass = Some(arg.value.clone());
                }
                Some(k) => kwds.push(ExpandedCallArg {
                    name: Some(k.to_string()),
                    value: arg.value.clone(),
                }),
            }
        }
        if positional.len() < 2 {
            return Err(pyrust_core::type_err!(
                "__build_class__: not enough arguments"
            ));
        }
        let func = positional[0].clone();
        if !matches!(func.kind(), ValueKind::UserFunction(_)) {
            return Err(pyrust_core::type_err!(
                "__build_class__: func must be a function"
            ));
        }
        let name = positional[1]
            .as_str()
            .ok_or_else(|| pyrust_core::type_err!("__build_class__: name is not a string"))?
            .to_string();
        let raw_bases = positional.split_off(2);
        let (resolved_bases, orig_bases) = self.resolve_values_mro_entries(raw_bases)?;

        // Compute winning metaclass per CPython's calculate_metaclass.
        let metaclass: Value = match explicit_metaclass {
            Some(meta) => {
                if let ValueKind::PyClass(meta_cls) = meta.kind() {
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
                    meta
                }
            }
            None => {
                if let Some(winner) = self.inherited_metaclass_winner(&resolved_bases)? {
                    Value::py_class(winner)
                } else if let Some(first) = resolved_bases.first()
                    && !matches!(first.kind(), ValueKind::PyClass(_))
                {
                    value_class(first)
                } else {
                    Value::py_class(type_class_singleton())
                }
            }
        };

        let bases_tuple = Value::tuple(resolved_bases);
        let namespace = match self.get_attr(&metaclass, "__prepare__") {
            Ok(prepare_fn) => {
                let mut prepare_args: ExpandedArgBuf = smallvec![
                    ExpandedCallArg {
                        name: None,
                        value: Value::string(name.clone()),
                    },
                    ExpandedCallArg {
                        name: None,
                        value: bases_tuple.clone(),
                    },
                ];
                prepare_args.extend(kwds.iter().cloned());
                self.call_function_expanded(prepare_fn, &prepare_args)?
            }
            Err(ref e) if e.class_name_is("AttributeError") => Value::dict(PyDict::default()),
            Err(e) => return Err(e),
        };

        // Run the class body function.  If it wraps a non-function-scope code
        // object (e.g. from `types.FunctionType(compile(...), globals())`),
        // execute it with `namespace` as locals; otherwise invoke it directly.
        let body_ret = self.call_function_expanded(func, &[])?;

        if let Some(orig) = orig_bases {
            self.namespace_set_item(&namespace, "__orig_bases__", Value::tuple(orig))?;
        }

        let mut call_args: ExpandedArgBuf = smallvec![
            ExpandedCallArg {
                name: None,
                value: Value::string(name),
            },
            ExpandedCallArg {
                name: None,
                value: bases_tuple,
            },
            ExpandedCallArg {
                name: None,
                value: namespace,
            },
        ];
        call_args.extend(kwds);
        let cls = self.call_function_expanded(metaclass, &call_args)?;

        if matches!(body_ret.kind(), ValueKind::BuiltinObject { .. })
            && matches!(cls.kind(), ValueKind::PyClass(_))
        {
            let _ = self.assign_attr(body_ret, "cell_contents", cls.clone());
        }
        Ok(cls)
    }
}
