impl Interpreter {
    /// Materialise a callback-capable bytearray slice RHS before entering the
    /// interpreter-free storage implementation.
    ///
    /// `pyrust-builtins` can validate bytes and already-materialised integer
    /// sequences, but it cannot drive a VM generator or call a user
    /// `__iter__`/`__index__`. Keep those callbacks at this boundary and pass
    /// the storage layer an owned list after every callback has completed.
    fn prepare_bytearray_slice_rhs(&mut self, value: Value) -> Result<Value> {
        let needs_iterator = match value.kind() {
            ValueKind::Generator(_) | ValueKind::PyInstance(_) | ValueKind::PyClass(_) => true,
            ValueKind::BuiltinObject { ops, .. } => {
                pyrust_builtins::mapping_proxy::is_object_proxy_ops(ops)
            }
            _ => false,
        };
        let mut items = if needs_iterator {
            let type_name = value_type_name_str(&value).into_owned();
            let iterator = match crate::interpreter::make_iterator(self, &value) {
                Ok(iterator) => iterator,
                Err(error) if error.class_name_is("TypeError") => {
                    return Err(pyrust_core::type_err!(
                        "cannot convert '{}' object to bytearray",
                        type_name
                    ));
                }
                Err(error) => return Err(error),
            };
            self.collect_iterable(&iterator)?
        } else {
            let materialized = match value.kind() {
                ValueKind::List(items) => Some(items.to_vec()),
                ValueKind::Tuple(items) => Some(items.to_vec()),
                _ => None,
            };
            let Some(materialized) = materialized else {
                return Ok(value);
            };
            materialized
        };

        for item in &mut items {
            if matches!(item.kind(), ValueKind::PyInstance(_)) {
                *item = self.resolve_byte_value(item.clone())?;
            }
        }
        Ok(Value::list(items))
    }

    /// Evaluate `obj[idx]` and return the result.
    ///
    /// Extracted from the `GetItem` VM dispatch arm so that changes to
    /// subscript-access semantics (__getitem__, slice handling, etc.) only
    /// require touching this method rather than vm.rs.
    pub(crate) fn exec_get_item(
        &mut self,
        regs: &RegSlice,
        num_locals: crate::bytecode::Reg,
        obj: crate::bytecode::Reg,
        idx: crate::bytecode::Reg,
    ) -> Result<Value> {
        if let Some(raw_i) = regs[idx as usize].as_int()
            && let Some(ov) = regs[obj as usize].as_some()
        {
            match ov.kind() {
                ValueKind::List(items) => {
                    let len = items.len() as i64;
                    let j = if raw_i < 0 { raw_i + len } else { raw_i };
                    if j >= 0 && (j as usize) < items.len() {
                        return Ok(items[j as usize].clone());
                    }
                    return Err(pyrust_core::index_err!("list index out of range"));
                }
                ValueKind::Tuple(items) => {
                    let len = items.len() as i64;
                    let j = if raw_i < 0 { raw_i + len } else { raw_i };
                    if j >= 0 && (j as usize) < items.len() {
                        return Ok(items[j as usize].clone());
                    }
                    return Err(pyrust_core::index_err!("tuple index out of range"));
                }
                ValueKind::Bytes(rc) => {
                    let len = rc.len() as i64;
                    let j = if raw_i < 0 { raw_i + len } else { raw_i };
                    if j >= 0 && (j as usize) < rc.len() {
                        return Ok(Value::int(rc[j as usize] as i64));
                    }
                    return Err(pyrust_core::index_err!("index out of range"));
                }
                ValueKind::BuiltinObject { ops, state } => {
                    if let Some(res) =
                        pyrust_builtins::memoryview::try_fast_byte_index(ops, state, raw_i)
                    {
                        return res;
                    }
                }
                _ => {}
            }
        }

        let idx_val = vm_read(regs, idx, num_locals)?;
        let obj_is_mapping = matches!(
            regs[obj as usize].as_some().map(|v| v.kind()),
            Some(ValueKind::Dict(_) | ValueKind::BuiltinObject { .. })
        );
        if !obj_is_mapping && let Some((lo, hi, st)) = Self::unpack_slice_key(&idx_val) {
            let obj_val = vm_read(regs, obj, num_locals)?;
            return self.eval_slice(&obj_val, lo, hi, st);
        }
        enum FastResult {
            Value(Value),
            DictLookup(Value),
            Miss,
        }
        let fast = if let Some(ov) = regs[obj as usize].as_some() {
            match ov.kind() {
                ValueKind::List(items) => {
                    if !matches!(
                        idx_val.kind(),
                        ValueKind::Int(_) | ValueKind::Bool(_) | ValueKind::BigInt(_)
                    ) {
                        FastResult::Miss
                    } else {
                        let i = normalize_index(&idx_val, items.len(), "list")?;
                        FastResult::Value(items[i].clone())
                    }
                }
                ValueKind::Tuple(items) => {
                    if !matches!(
                        idx_val.kind(),
                        ValueKind::Int(_) | ValueKind::Bool(_) | ValueKind::BigInt(_)
                    ) {
                        FastResult::Miss
                    } else {
                        let i = normalize_index(&idx_val, items.len(), "tuple")?;
                        FastResult::Value(items[i].clone())
                    }
                }
                ValueKind::Dict(_) => FastResult::DictLookup(ov.clone()),
                _ => FastResult::Miss,
            }
        } else {
            FastResult::Miss
        };
        match fast {
            FastResult::Value(r) => Ok(r),
            FastResult::DictLookup(dict_val) => self
                .dict_lookup_value(&dict_val, &idx_val)?
                .map(|(_, v)| v)
                .ok_or_else(|| PyError::key_error(idx_val.clone())),
            FastResult::Miss => {
                let obj_val = vm_read(regs, obj, num_locals)?;
                // bytearray honors __index__ on a non-int subscript like bytes
                // (#1908).  Resolve only for a PyInstance index — this check is
                // reached only after the int/list/tuple fast paths miss, so the
                // hot `ba[i]` path never runs it.
                if matches!(idx_val.kind(), ValueKind::PyInstance(_))
                    && matches!(
                        obj_val.kind(),
                        ValueKind::BuiltinObject { ops, .. }
                            if ops.canonical_class_tag()
                                == Some(pyrust_core::CanonicalClassTag::Bytearray)
                    )
                {
                    let resolved = self.call_index_protocol(&idx_val, "bytearray")?;
                    return self.eval_index(&obj_val, resolved);
                }
                self.eval_index(&obj_val, idx_val)
            }
        }
    }

    /// Execute an rvalue slice read `obj[lo:hi:step]` (the `GetSlice` opcode,
    /// CPython BINARY_SLICE analogue).  Reads the three contiguous bound
    /// registers (`base`, `base+1`, `base+2`) and slices `obj` directly via
    /// `eval_slice`, which only materialises a real `slice` object for the
    /// PyInstance `__getitem__` / BuiltinObject paths — built-in sequences skip
    /// the per-access `slice`-object allocation entirely (#1964).
    pub(crate) fn exec_get_slice(
        &mut self,
        regs: &RegSlice,
        num_locals: crate::bytecode::Reg,
        obj: crate::bytecode::Reg,
        base: crate::bytecode::Reg,
    ) -> Result<Value> {
        let start = vm_read(regs, base, num_locals)?;
        let stop = vm_read(regs, base + 1, num_locals)?;
        let step = vm_read(regs, base + 2, num_locals)?;
        let lo = if start.is_none() { None } else { Some(start) };
        let hi = if stop.is_none() { None } else { Some(stop) };
        let st = if step.is_none() { None } else { Some(step) };
        // Tuple payloads are reference counted, so this clone is O(1). Keeping
        // an owned Value also ensures that any user `__index__` callback invoked
        // while resolving a bound may reassign the source register without
        // invalidating a borrow into that register.
        let obj_val = vm_read(regs, obj, num_locals)?;
        // Mapping targets (dict) treat slice notation as a *key lookup*, not a
        // slice: `d[1:2]` builds the slice object and looks it up as a key
        // (KeyError if absent), matching CPython and the prior BuildSlice +
        // GetItem path.  Build a real slice object and dispatch through
        // eval_index so the dict lookup runs.  eval_slice handles every other
        // target (built-in sequences, range, BuiltinObject, PyInstance).
        if matches!(obj_val.kind(), ValueKind::Dict(_)) {
            let slice_val = make_slice_value(lo, hi, st);
            return self.eval_index(&obj_val, slice_val);
        }
        self.eval_slice(&obj_val, lo, hi, st)
    }

    /// `list[lo:hi:st] = val` on a `list` or on a list subclass's backing
    /// list: `val` may be any iterable (a list is snapshotted first, so
    /// `l[:] = l` is safe).
    fn list_slice_store(
        &mut self,
        list: &Value,
        lo: Option<Value>,
        hi: Option<Value>,
        st: Option<Value>,
        val: &Value,
    ) -> Result<()> {
        let lo = self.resolve_slice_bound_val(lo)?;
        let hi = self.resolve_slice_bound_val(hi)?;
        let st = self.resolve_slice_bound_val(st)?;
        let new_items = match val.kind() {
            ValueKind::List(v) => v.to_vec(),
            _ => self
                .collect_iterable(val)
                .map_err(|_| pyrust_core::type_err!("can only assign an iterable"))?,
        };
        list.list_with_mut(|items| {
            Self::slice_setitem(items, lo.as_ref(), hi.as_ref(), st.as_ref(), new_items)
        })
        .unwrap_or_else(|| {
            Err(pyrust_core::type_err!(
                "'{}' object does not support item assignment",
                value_type_name_str(list)
            ))
        })
    }

    /// Execute `obj[idx] = val`.
    ///
    /// Extracted from the `SetItem` VM dispatch arm so that changes to
    /// subscript-assignment semantics (__setitem__, slice assignment, etc.)
    /// only require touching this method rather than vm.rs.
    pub(crate) fn exec_set_item(
        &mut self,
        regs: &mut RegSlice,
        num_locals: crate::bytecode::Reg,
        obj: crate::bytecode::Reg,
        idx: crate::bytecode::Reg,
        val: crate::bytecode::Reg,
    ) -> Result<()> {
        self.exec_set_item_inner(None, regs, num_locals, obj, idx, val)
    }

    /// Site-aware `Insn::SetItem` entry used by the VM dispatch loop so
    /// unoverridden `collections.defaultdict` writes can hit their per-site
    /// cache (#3633).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn exec_set_item_site(
        &mut self,
        code: &crate::bytecode::FnCode,
        site_pc: usize,
        regs: &mut RegSlice,
        num_locals: crate::bytecode::Reg,
        obj: crate::bytecode::Reg,
        idx: crate::bytecode::Reg,
        val: crate::bytecode::Reg,
    ) -> Result<()> {
        self.exec_set_item_inner(Some((code, site_pc)), regs, num_locals, obj, idx, val)
    }

    #[inline(always)]
    fn exec_set_item_inner(
        &mut self,
        site: Option<(&crate::bytecode::FnCode, usize)>,
        regs: &mut RegSlice,
        num_locals: crate::bytecode::Reg,
        obj: crate::bytecode::Reg,
        idx: crate::bytecode::Reg,
        val: crate::bytecode::Reg,
    ) -> Result<()> {
        let int_key = regs[idx as usize].as_int();
        if let Some(raw_i) = int_key
            && let Some(len) = regs[obj as usize].list_len()
        {
            let j = if raw_i < 0 { raw_i + len as i64 } else { raw_i };
            if j >= 0 && (j as usize) < len {
                let v = regs[val as usize].clone();
                regs[obj as usize].list_with_mut(|items| {
                    items[j as usize] = v;
                });
            } else {
                return Err(pyrust_core::index_err!(
                    "list assignment index out of range"
                ));
            }
            return Ok(());
        }
        // Exact dict with a key whose store cannot run Python code (#3722):
        // one borrow, no register clones.  Tested after the list store so
        // `list[i] = v` pays nothing for it.
        if try_exact_dict_set_item(
            &regs[obj as usize],
            &regs[idx as usize],
            &regs[val as usize],
        ) {
            return Ok(());
        }
        if let Some(raw_i) = int_key {
            // Fast path for `dict[int] = val` (#2924): skips `value_to_pykey`,
            // `ValueKind` dispatch, and cloning the dict `Rc` when no object
            // key hash candidate forces user `__eq__`.
            if regs[obj as usize].get_dict_rc().is_some() {
                let val_val = vm_read(regs, val, num_locals)?;
                let deferred = crate::interpreter::collection_keys::try_dict_insert_primitive_fast(
                    &regs[obj as usize],
                    PyKey::Int(raw_i),
                    val_val,
                )?;
                if let Some((key, val_val)) = deferred {
                    let dict_val = regs[obj as usize].clone();
                    return self.dict_insert_value(&dict_val, key, val_val);
                }
                return Ok(());
            }
        }
        let idx_val = vm_read(regs, idx, num_locals)?;
        let val_val = vm_read(regs, val, num_locals)?;
        if regs[obj as usize].list_len().is_some()
            && let Some((lo, hi, st)) = Self::unpack_slice_key(&idx_val)
        {
            let list = regs[obj as usize].clone();
            return self.list_slice_store(&list, lo, hi, st, &val_val);
        }
        let target_kind = regs[obj as usize]
            .as_some()
            .map(|v| match v.kind() {
                ValueKind::List(_) => 1u8,
                ValueKind::Dict(_) => 2u8,
                ValueKind::PyInstance(_) => 3u8,
                ValueKind::BuiltinObject { .. } => 4u8,
                _ => 0u8,
            })
            .unwrap_or(0);
        match target_kind {
            1 => {
                let len = regs[obj as usize].list_len().unwrap_or(0);
                let idx_resolved = self.call_index_protocol(&idx_val, "list")?;
                let i = normalize_index_write(&idx_resolved, len, "list")?;
                regs[obj as usize].list_with_mut(|items| {
                    items[i] = val_val;
                });
            }
            2 => {
                self.set_item_into_dict(regs, obj, idx_val, val_val)?;
            }
            3 => {
                let (idx_val, val_val) = if let Some((code, site_pc)) = site {
                    match try_exec_defaultdict_setitem_cached(
                        self,
                        code,
                        site_pc,
                        &regs[obj as usize],
                        idx_val,
                        val_val,
                    )? {
                        None => return Ok(()),
                        Some(pair) => pair,
                    }
                } else {
                    (idx_val, val_val)
                };
                let obj_val = vm_read(regs, obj, num_locals)?;
                if let ValueKind::PyInstance(inst) = obj_val.kind() {
                    let inst_rc = Rc::clone(inst);
                    if let Some(backing) = builtin_data_backing(&obj_val) {
                        enum BkKind {
                            Dict,
                            List,
                            Other,
                        }
                        let bk_kind = match backing.kind() {
                            ValueKind::Dict(_) => BkKind::Dict,
                            ValueKind::List(_) => BkKind::List,
                            _ => BkKind::Other,
                        };
                        // A dict or list subclass override is observable for
                        // every key type: it may validate, transform, log, or
                        // decline the store altogether.  Restricting this probe
                        // to object keys bypassed user `__setitem__` for
                        // int/str keys.
                        if matches!(bk_kind, BkKind::Dict | BkKind::List) {
                            let class = Rc::clone(&inst_rc.borrow().class);
                            let user_setitem =
                                lookup_class_attr(&class, "__setitem__").filter(|v| {
                                    inherited_primitive_builtin_slot_kind(&class, "__setitem__", v)
                                        .is_none()
                                });
                            if let Some(method_val) = user_setitem {
                                invoke_class_method(
                                    self,
                                    method_val,
                                    Value::py_instance(inst_rc),
                                    &[
                                        ExpandedCallArg {
                                            name: None,
                                            value: idx_val,
                                        },
                                        ExpandedCallArg {
                                            name: None,
                                            value: val_val,
                                        },
                                    ],
                                )?;
                                return Ok(());
                            }
                        }
                        match bk_kind {
                            BkKind::Dict => {
                                self.dict_set_value(&backing, idx_val, val_val)?;
                                return Ok(());
                            }
                            BkKind::List => {
                                if let Some((lo, hi, st)) = Self::unpack_slice_key(&idx_val) {
                                    return self.list_slice_store(&backing, lo, hi, st, &val_val);
                                }
                                let len = backing.list_len().unwrap_or(0);
                                let idx_resolved = self.call_index_protocol(&idx_val, "list")?;
                                let i = normalize_index_write(&idx_resolved, len, "list")?;
                                backing.list_with_mut(|items| {
                                    items[i] = val_val;
                                });
                                return Ok(());
                            }
                            BkKind::Other => {}
                        }
                    }
                    let class = Rc::clone(&inst_rc.borrow().class);
                    if let Some(method_val) = lookup_class_attr(&class, "__setitem__") {
                        invoke_class_method(
                            self,
                            method_val,
                            Value::py_instance(inst_rc),
                            &[
                                ExpandedCallArg {
                                    name: None,
                                    value: idx_val,
                                },
                                ExpandedCallArg {
                                    name: None,
                                    value: val_val,
                                },
                            ],
                        )?;
                        return Ok(());
                    }
                    let class_name = class.borrow().name.clone();
                    return Err(pyrust_core::type_err!(
                        "'{}' object does not support item assignment",
                        class_name
                    ));
                }
                let tname = value_type_name_str(&regs[obj as usize]);
                return Err(pyrust_core::type_err!(
                    "'{}' object does not support item assignment",
                    tname
                ));
            }
            4 => {
                let obj_val = vm_read(regs, obj, num_locals)?;
                let is_memoryview = pyrust_builtins::memoryview::is_memoryview(&obj_val);
                if is_memoryview {
                    if let Some((lo, hi, st)) = Self::unpack_slice_key(&idx_val) {
                        let lo = self.resolve_slice_bound_val(lo)?;
                        let hi = self.resolve_slice_bound_val(hi)?;
                        let st = self.resolve_slice_bound_val(st)?;
                        let slice_val = make_slice_value(lo, hi, st);
                        // If RHS is a PyInstance implementing PEP 688 `__buffer__`,
                        // acquire a temporary memoryview and release it after assignment.
                        let (rhs_val, temp_mv) =
                            if matches!(val_val.kind(), ValueKind::PyInstance(_)) {
                                let mv = crate::interpreter::acquire_buffer_view(
                                    self,
                                    &val_val,
                                    crate::interpreter::BUF_FULL_RO,
                                )?;
                                (mv.clone(), Some(mv))
                            } else {
                                (val_val, None)
                            };
                        let res = if let ValueKind::BuiltinObject { ops, state } = obj_val.kind() {
                            ops.set_item(state, &slice_val, rhs_val)
                        } else {
                            Ok(())
                        };
                        if let Some(mv) = temp_mv {
                            let _ = crate::interpreter::release_memoryview_with_interp(self, &mv);
                        }
                        res?;
                    } else {
                        let resolved_idx = if matches!(idx_val.kind(), ValueKind::PyInstance(_)) {
                            self.call_index_protocol(&idx_val, "memoryview")?
                        } else {
                            idx_val
                        };
                        if let ValueKind::BuiltinObject { ops, state } = obj_val.kind() {
                            ops.set_item(state, &resolved_idx, val_val)?;
                        }
                    }
                    return Ok(());
                }
                // bytearray item assignment honors the __index__ protocol on
                // both the index and the assigned value (#1908). bytearray's
                // receiver-only set_item can't reach user dunders, so resolve
                // here before delegating. The hot `ba[i] = v` int/bool path is
                // untouched: protocol resolution only runs when the index is a
                // PyInstance / slice object or the value is a PyInstance — a
                // plain-int index with a plain-int/bool value skips it entirely
                // and goes straight to set_item, matching master.
                let needs_resolve = matches!(
                    idx_val.kind(),
                    ValueKind::PyInstance(_) | ValueKind::BuiltinObject { .. }
                ) || matches!(val_val.kind(), ValueKind::PyInstance(_));
                let is_bytearray = matches!(
                    obj_val.kind(),
                    ValueKind::BuiltinObject { ops, .. }
                        if ops.canonical_class_tag()
                            == Some(pyrust_core::CanonicalClassTag::Bytearray)
                );
                let (idx_val, val_val) = if needs_resolve && is_bytearray {
                    if let Some((lo, hi, st)) = Self::unpack_slice_key(&idx_val) {
                        // Slice assignment: resolve the __index__ bounds and
                        // rebuild the slice; element resolution stays in
                        // set_item (#1908).
                        let lo = self.resolve_slice_bound_val(lo)?;
                        let hi = self.resolve_slice_bound_val(hi)?;
                        let st = self.resolve_slice_bound_val(st)?;
                        (make_slice_value(lo, hi, st), val_val)
                    } else {
                        let resolved_idx = self.call_index_protocol(&idx_val, "bytearray")?;
                        // Resolve the assigned value's __index__ only when it is
                        // a PyInstance carrying one; otherwise leave it untouched
                        // so set_item's value_to_byte produces the correct error
                        // ("byte must be in range(0, 256)" / "'X' object cannot be
                        // interpreted as an integer").
                        let resolved_val = self.resolve_byte_value(val_val)?;
                        (resolved_idx, resolved_val)
                    }
                } else {
                    (idx_val, val_val)
                };
                let val_val = if is_bytearray && Self::unpack_slice_key(&idx_val).is_some() {
                    self.prepare_bytearray_slice_rhs(val_val)?
                } else {
                    val_val
                };
                let obj_val = vm_read(regs, obj, num_locals)?;
                if let ValueKind::BuiltinObject { ops, state } = obj_val.kind() {
                    ops.set_item(state, &idx_val, val_val)?;
                }
            }
            _ => {
                let tname = value_type_name_str(&regs[obj as usize]);
                return Err(pyrust_core::type_err!(
                    "'{}' object does not support item assignment",
                    tname
                ));
            }
        }
        Ok(())
    }

    /// Assign into a dict target for `obj[idx] = val`, including the
    /// module-globals write-through (issue #970): when the dict is
    /// `module_globals_dict`, mirror the write to the script frame's
    /// fastlocal register and bump the LoadGlobal cache version.
    fn set_item_into_dict(
        &mut self,
        regs: &mut RegSlice,
        obj: crate::bytecode::Reg,
        idx_val: Value,
        val_val: Value,
    ) -> Result<()> {
        let dict_val = regs[obj as usize]
            .as_some()
            .cloned()
            .unwrap_or(Value::none());
        self.dict_set_value(&dict_val, idx_val, val_val)
    }

    /// Execute `del obj[idx]`.
    ///
    /// Extracted from the `DeleteItem` VM dispatch arm so that changes to
    /// subscript-deletion semantics (__delitem__, slice deletion, etc.) only
    /// require touching this method rather than vm.rs.
    pub(crate) fn exec_delete_item(
        &mut self,
        regs: &mut RegSlice,
        num_locals: crate::bytecode::Reg,
        obj: crate::bytecode::Reg,
        idx: crate::bytecode::Reg,
    ) -> Result<()> {
        let idx_val = vm_read(regs, idx, num_locals)?;
        let is_list_target = regs[obj as usize].list_len().is_some();
        if is_list_target && let Some((lo, hi, st)) = Self::unpack_slice_key(&idx_val) {
            let lo = self.resolve_slice_bound_val(lo)?;
            let hi = self.resolve_slice_bound_val(hi)?;
            let st = self.resolve_slice_bound_val(st)?;
            let updated = regs[obj as usize].list_with_mut(|items| {
                Self::slice_delitem(items, lo.as_ref(), hi.as_ref(), st.as_ref())
            });
            return match updated {
                Some(r) => r,
                None => {
                    let tname = value_type_name_str(&regs[obj as usize]);
                    Err(pyrust_core::type_err!(
                        "'{}' object does not support item deletion",
                        tname
                    ))
                }
            };
        }
        let target_kind = regs[obj as usize]
            .as_some()
            .map(|v| match v.kind() {
                ValueKind::List(_) => 1u8,
                ValueKind::Dict(_) => 2u8,
                ValueKind::BuiltinObject { .. } => 3u8,
                _ => 0u8,
            })
            .unwrap_or(0);
        if target_kind == 1 {
            let len = regs[obj as usize].list_len().unwrap_or(0);
            let idx_resolved = self.call_index_protocol(&idx_val, "list")?;
            let i = normalize_index_write(&idx_resolved, len, "list")?;
            regs[obj as usize].list_with_mut(|items| {
                if i + 1 == items.len() {
                    items.pop();
                } else {
                    items.remove(i);
                }
            });
            return Ok(());
        }
        if target_kind == 2 {
            // Route every key through the shared fast-get/eq-aware lookup so
            // primitive probes can delete an equal stored Object (#2820).
            let dict_val = regs[obj as usize]
                .as_some()
                .cloned()
                .unwrap_or(Value::none());
            let found = self.dict_lookup_value(&dict_val, &idx_val)?;
            if let Some((idx, _)) = found {
                regs[obj as usize].dict_with_mut(|dict| {
                    dict.shift_remove_index(idx);
                });
            } else {
                return Err(PyError::key_error(idx_val.clone()));
            }
            return Ok(());
        }
        if target_kind == 3 {
            let obj_val = vm_read(regs, obj, num_locals)?;
            if let ValueKind::BuiltinObject { ops, state } = obj_val.kind() {
                ops.delete_item(state, &idx_val)?;
            }
            return Ok(());
        }
        let obj_val = vm_read(regs, obj, num_locals)?;
        if let ValueKind::PyInstance(inst) = obj_val.kind() {
            let inst_rc = Rc::clone(inst);
            let class = Rc::clone(&inst_rc.borrow().class);
            if let Some(method_val) = lookup_class_attr(&class, "__delitem__") {
                invoke_class_method(
                    self,
                    method_val,
                    Value::py_instance(inst_rc),
                    &[ExpandedCallArg {
                        name: None,
                        value: idx_val,
                    }],
                )?;
                return Ok(());
            }
            let class_name = class.borrow().name.clone();
            return Err(pyrust_core::type_err!(
                "'{class_name}' object does not support item deletion"
            ));
        }
        let tname = value_type_name_str(&regs[obj as usize]);
        let msg = if Self::unpack_slice_key(&idx_val).is_some() {
            format!("'{}' object does not support item deletion", tname)
        } else {
            format!("'{}' object doesn't support item deletion", tname)
        };
        Err(pyrust_core::type_err!(msg))
    }
}
