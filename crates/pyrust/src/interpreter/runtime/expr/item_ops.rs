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
        let obj_ref = &regs[obj as usize];
        let idx_ref = &regs[idx as usize];
        // Exact built-in `dict` (strictly not `dict` subclasses, which are
        // `PyInstance` and may define `__missing__` or override `__getitem__`):
        // probe pure hashable keys directly in place without cloning `obj`/`idx`
        // or falling through to `eval_index`, preserving exact `TypeError` for
        // unhashable keys and exact `KeyError(key)` formatting (#4232).
        if obj_ref.is_dict() && !idx_ref.is_unset() {
            if let Some(hit) =
                crate::interpreter::exact_dict_pure_key_probe(obj_ref, idx_ref, |v| v.cloned())
            {
                return hit.ok_or_else(|| PyError::key_error(idx_ref.clone()));
            }
            let idx_val = idx_ref.clone();
            let dict_val = obj_ref.clone();
            return self
                .dict_lookup_value(&dict_val, &idx_val)?
                .map(|(_, v)| v)
                .ok_or_else(|| PyError::key_error(idx_val));
        }

        if let Some(raw_i) = idx_ref.as_int()
            && let Some(ov) = obj_ref.as_some()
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
        let fast = if let Some(ov) = regs[obj as usize].as_some() {
            match ov.kind() {
                ValueKind::List(items) => {
                    if !matches!(
                        idx_val.kind(),
                        ValueKind::Int(_) | ValueKind::Bool(_) | ValueKind::BigInt(_)
                    ) {
                        None
                    } else {
                        let i = normalize_index(&idx_val, items.len(), "list")?;
                        Some(items[i].clone())
                    }
                }
                ValueKind::Tuple(items) => {
                    if !matches!(
                        idx_val.kind(),
                        ValueKind::Int(_) | ValueKind::Bool(_) | ValueKind::BigInt(_)
                    ) {
                        None
                    } else {
                        let i = normalize_index(&idx_val, items.len(), "tuple")?;
                        Some(items[i].clone())
                    }
                }
                _ => None,
            }
        } else {
            None
        };
        if let Some(r) = fast {
            return Ok(r);
        }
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

    /// Execute an rvalue slice read `obj[lo:hi:step]` (the `GetSlice` opcode,
    /// CPython BINARY_SLICE analogue).  Borrows `obj` and the three contiguous
    /// bound registers (`base`, `base+1`, `base+2`) without cloning on the
    /// common exact-sequence (`list`/`tuple`/ASCII `str`/`bytes`) +
    /// `None|inline int|bool` fast path, falling back to owned `Value` clones
    /// and `eval_index`/`eval_slice` for `dict`, non-ASCII `str`, `range`,
    /// `BigInt`, `__index__`, `PyInstance`, and `BuiltinObject` targets.
    ///
    /// Marked `#[inline(never)]` so `run_bytecode_inner_impl` frame size stays
    /// flat.
    #[inline(never)]
    pub(crate) fn exec_get_slice(
        &mut self,
        regs: &RegSlice,
        num_locals: crate::bytecode::Reg,
        obj: crate::bytecode::Reg,
        base: crate::bytecode::Reg,
    ) -> Result<Value> {
        let obj_ref = &regs[obj as usize];
        let start_ref = &regs[base as usize];
        let stop_ref = &regs[(base + 1) as usize];
        let step_ref = &regs[(base + 2) as usize];
        // Preserve exact left-to-right UnboundLocalError / NameError reporting
        // (`obj`, `start`, `stop`, `step`) without cloning live registers.
        if obj_ref.is_unset() || start_ref.is_unset() || stop_ref.is_unset() || step_ref.is_unset()
        {
            if obj_ref.is_unset() {
                return Err(vm_read(regs, obj, num_locals).unwrap_err());
            }
            if start_ref.is_unset() {
                return Err(vm_read(regs, base, num_locals).unwrap_err());
            }
            if stop_ref.is_unset() {
                return Err(vm_read(regs, base + 1, num_locals).unwrap_err());
            }
            return Err(vm_read(regs, base + 2, num_locals).unwrap_err());
        }

        if let (Some(lo), Some(hi), Some(st)) = (
            try_slice_bound_inline(start_ref),
            try_slice_bound_inline(stop_ref),
            try_slice_bound_inline(step_ref),
        ) {
            if obj_ref.is_list() {
                let items = obj_ref.as_list().expect("checked is_list");
                return fast_slice_list(&items, lo, hi, st);
            }
            if let Some(items) = obj_ref.as_tuple() {
                return fast_slice_tuple(obj_ref, items, lo, hi, st);
            }
            if obj_ref.is_str() {
                if obj_ref.str_is_ascii() {
                    let text = obj_ref.as_str().expect("checked is_str");
                    return fast_slice_ascii_str(obj_ref, text, lo, hi, st);
                }
            } else if !obj_ref.is_dict()
                && !obj_ref.is_set()
                && let ValueKind::Bytes(bytes) = obj_ref.kind()
            {
                return fast_slice_bytes(obj_ref, bytes.as_slice(), lo, hi, st);
            }
        }

        self.exec_get_slice_slow(regs, obj, base)
    }

    /// Cold fallback for `exec_get_slice` when the target or any bound needs
    /// full protocol dispatch (`dict`, non-ASCII `str`, `range`/`BigRange`,
    /// `BigInt`, `__index__`, `PyInstance`, `BuiltinObject`, or type errors).
    ///
    /// Keeping an owned `Value` for `obj` ensures any user `__index__` callback
    /// invoked while resolving a bound may reassign the source register without
    /// invalidating a borrow into that register (#2114).
    #[cold]
    #[inline(never)]
    fn exec_get_slice_slow(
        &mut self,
        regs: &RegSlice,
        obj: crate::bytecode::Reg,
        base: crate::bytecode::Reg,
    ) -> Result<Value> {
        let start_ref = &regs[base as usize];
        let stop_ref = &regs[(base + 1) as usize];
        let step_ref = &regs[(base + 2) as usize];
        let lo = if start_ref.is_none() {
            None
        } else {
            Some(start_ref.clone())
        };
        let hi = if stop_ref.is_none() {
            None
        } else {
            Some(stop_ref.clone())
        };
        let st = if step_ref.is_none() {
            None
        } else {
            Some(step_ref.clone())
        };
        let obj_val = regs[obj as usize].clone();
        // Mapping targets (dict) treat slice notation as a *key lookup*, not a
        // slice: `d[1:2]` builds the slice object and looks it up as a key
        // (KeyError if absent), matching CPython and the prior BuildSlice +
        // GetItem path.  Build a real slice object and dispatch through
        // eval_index so the dict lookup runs.  eval_slice handles every other
        // target (built-in sequences, range, BuiltinObject, PyInstance).
        if obj_val.is_dict() {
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
    #[inline(never)]
    pub(crate) fn exec_set_item(
        &mut self,
        regs: &mut RegSlice,
        num_locals: crate::bytecode::Reg,
        obj: crate::bytecode::Reg,
        idx: crate::bytecode::Reg,
        val: crate::bytecode::Reg,
    ) -> Result<()> {
        if let Some(res) = exec_set_item_fast(regs, obj, idx, val) {
            return res;
        }
        self.exec_set_item_slow(None, regs, num_locals, obj, idx, val)
    }

    /// Site-aware `Insn::SetItem` entry used by the VM dispatch loop so
    /// unoverridden `collections.defaultdict` writes can hit their per-site
    /// cache (#3633).
    ///
    /// Marked `#[inline(never)]` so `run_bytecode_inner_impl` frame size stays
    /// flat while exact `list[int] = v` and `dict[pure_key] = v` complete in
    /// one out-of-line hop with zero cold-path register spills.
    #[inline(never)]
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
        if let Some(res) = exec_set_item_fast(regs, obj, idx, val) {
            return res;
        }
        self.exec_set_item_slow(Some((code, site_pc)), regs, num_locals, obj, idx, val)
    }

    #[cold]
    #[inline(never)]
    fn exec_set_item_slow(
        &mut self,
        site: Option<(&crate::bytecode::FnCode, usize)>,
        regs: &mut RegSlice,
        num_locals: crate::bytecode::Reg,
        obj: crate::bytecode::Reg,
        idx: crate::bytecode::Reg,
        val: crate::bytecode::Reg,
    ) -> Result<()> {
        let int_key = if regs[idx as usize].is_unset() {
            None
        } else {
            regs[idx as usize].as_int()
        };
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

/// Extract an inline slice bound (`None`, inline `i48` `int`, or `bool`) with
/// zero clones and zero heap dereferences.  Returns `None` for any bound that
/// requires full protocol resolution (`BigInt`, `PyInt64`, `__index__`, or
/// invalid type).
#[inline(always)]
fn try_slice_bound_inline(v: &Value) -> Option<Option<i64>> {
    if v.is_none() {
        Some(None)
    } else if let Some(i) = v.as_inline_int() {
        Some(Some(i))
    } else if v.is_bool() {
        Some(Some(if v.as_bool() { 1 } else { 0 }))
    } else {
        None
    }
}

/// Resolve `slice.indices(len)` for inline `i48`/`bool`/`None` bounds.
#[inline(always)]
fn resolve_slice_bounds_inline(
    len: i64,
    lo: Option<i64>,
    hi: Option<i64>,
    st: Option<i64>,
) -> Result<(i64, i64, i64)> {
    let step = match st {
        None => 1,
        Some(0) => return Err(pyrust_core::value_err!("slice step cannot be zero")),
        Some(s) => s,
    };
    if step > 0 {
        let start = match lo {
            None => 0,
            Some(i) if i < 0 => (i + len).max(0),
            Some(i) => i.min(len),
        };
        let end = match hi {
            None => len,
            Some(i) if i < 0 => (i + len).max(0),
            Some(i) => i.min(len),
        };
        Ok((start, end, step))
    } else {
        let max_idx = len - 1;
        let start = match lo {
            None => max_idx,
            Some(i) if i < 0 => (i + len).max(-1),
            Some(i) => i.min(max_idx),
        };
        let end = match hi {
            None => -1,
            Some(i) if i < 0 => (i + len).max(-1),
            Some(i) => i.min(max_idx),
        };
        Ok((start, end, step))
    }
}

/// Element count for a non-unit stepped slice whose bounds were produced by
/// [`resolve_slice_bounds_inline`] (so `step != 0` and fits inline `i48`).
#[inline(always)]
fn slice_step_count(start: i64, end: i64, step: i64) -> usize {
    if step > 0 {
        if end > start {
            (((end - start) as u64 - 1) / (step as u64) + 1) as usize
        } else {
            0
        }
    } else if start > end {
        (((start - end) as u64 - 1) / ((-step) as u64) + 1) as usize
    } else {
        0
    }
}

#[inline]
fn fast_slice_list(
    items: &[Value],
    lo: Option<i64>,
    hi: Option<i64>,
    st: Option<i64>,
) -> Result<Value> {
    let len = items.len() as i64;
    let (start, end, step) = resolve_slice_bounds_inline(len, lo, hi, st)?;
    if step == 1 {
        let s = start as usize;
        let e = end.max(start) as usize;
        let slice = &items[s..e];
        return Ok(Value::list_build_with(slice.len(), |out| {
            out.extend_from_slice(slice);
        }));
    }
    let count = slice_step_count(start, end, step);
    Ok(Value::list_build_with(count, |out| {
        let mut i = start;
        for k in 0..count {
            out.push(items[i as usize].clone());
            if k + 1 != count {
                i += step;
            }
        }
    }))
}

#[inline]
fn fast_slice_tuple(
    target: &Value,
    items: &[Value],
    lo: Option<i64>,
    hi: Option<i64>,
    st: Option<i64>,
) -> Result<Value> {
    let len = items.len() as i64;
    let (start, end, step) = resolve_slice_bounds_inline(len, lo, hi, st)?;
    if step == 1 {
        if start == 0 && end == len {
            return Ok(target.clone());
        }
        let s = start as usize;
        let e = end.max(start) as usize;
        return Ok(Value::tuple_from_slice(&items[s..e]));
    }
    let count = slice_step_count(start, end, step);
    match count {
        0 => Ok(Value::empty_tuple()),
        1 => Ok(Value::tuple_from_slice(std::slice::from_ref(
            &items[start as usize],
        ))),
        2 => Ok(Value::tuple_pair(
            items[start as usize].clone(),
            items[(start + step) as usize].clone(),
        )),
        3 => Ok(Value::tuple_triple(
            items[start as usize].clone(),
            items[(start + step) as usize].clone(),
            items[(start + step + step) as usize].clone(),
        )),
        _ => {
            let mut out = Vec::with_capacity(count);
            let mut i = start;
            for k in 0..count {
                out.push(items[i as usize].clone());
                if k + 1 != count {
                    i += step;
                }
            }
            Ok(Value::tuple(out))
        }
    }
}

#[inline]
fn fast_slice_ascii_str(
    target: &Value,
    text: &str,
    lo: Option<i64>,
    hi: Option<i64>,
    st: Option<i64>,
) -> Result<Value> {
    let len = text.len() as i64;
    let (start, end, step) = resolve_slice_bounds_inline(len, lo, hi, st)?;
    if step == 1 {
        if start == 0 && end == len {
            return Ok(target.clone());
        }
        let s = start as usize;
        let e = end.max(start) as usize;
        if s >= e {
            return Ok(Value::empty_str());
        }
        return Ok(target.string_slice(s, e));
    }
    let count = slice_step_count(start, end, step);
    if count == 0 {
        return Ok(Value::empty_str());
    }
    let bytes = text.as_bytes();
    if count <= u32::MAX as usize {
        // SAFETY: caller verified `target.str_is_ascii()`, so every byte in
        // `bytes` is ASCII (`< 0x80`), every slot in `buf` is initialized, and
        // the resulting buffer is valid ASCII UTF-8.
        return Ok(unsafe {
            Value::string_from_fill(count, |buf| {
                let mut i = start;
                for (k, dst) in buf.iter_mut().enumerate() {
                    *dst = bytes[i as usize];
                    if k + 1 != count {
                        i += step;
                    }
                }
                Some(true)
            })
        });
    }
    let mut out = String::with_capacity(count);
    let mut i = start;
    for k in 0..count {
        out.push(bytes[i as usize] as char);
        if k + 1 != count {
            i += step;
        }
    }
    Ok(Value::string(out))
}

#[inline]
fn fast_slice_bytes(
    target: &Value,
    bytes: &[u8],
    lo: Option<i64>,
    hi: Option<i64>,
    st: Option<i64>,
) -> Result<Value> {
    let len = bytes.len() as i64;
    let (start, end, step) = resolve_slice_bounds_inline(len, lo, hi, st)?;
    if step == 1 {
        if start == 0 && end == len {
            return Ok(target.clone());
        }
        let s = start as usize;
        let e = end.max(start) as usize;
        return Ok(Value::bytes_from_slice(&bytes[s..e]));
    }
    let count = slice_step_count(start, end, step);
    if count == 0 {
        return Ok(Value::bytes_empty());
    }
    if count == 1 {
        return Ok(Value::bytes_single(bytes[start as usize]));
    }
    if count <= 32 {
        let mut buf = [0u8; 32];
        let mut i = start;
        for (k, dst) in buf[..count].iter_mut().enumerate() {
            *dst = bytes[i as usize];
            if k + 1 != count {
                i += step;
            }
        }
        return Ok(Value::bytes_from_slice(&buf[..count]));
    }
    let mut out = Vec::with_capacity(count);
    let mut i = start;
    for k in 0..count {
        out.push(bytes[i as usize]);
        if k + 1 != count {
            i += step;
        }
    }
    Ok(Value::bytes(out))
}

/// Fast-path `obj[idx] = val` for exact `list[inline_int] = val` and exact
/// `dict[pure_key] = val` with zero extra out-of-line call hops.
#[inline(always)]
fn exec_set_item_fast(
    regs: &mut RegSlice,
    obj: crate::bytecode::Reg,
    idx: crate::bytecode::Reg,
    val: crate::bytecode::Reg,
) -> Option<Result<()>> {
    if regs[obj as usize].is_list() {
        let idx_ref = &regs[idx as usize];
        let val_ref = &regs[val as usize];
        if !idx_ref.is_unset()
            && !val_ref.is_unset()
            && let Some(raw_i) = idx_ref.as_inline_int()
        {
            let v = val_ref.clone();
            let replaced = regs[obj as usize].list_with_mut(|items| {
                let len = items.len() as i64;
                let j = if raw_i < 0 { raw_i + len } else { raw_i };
                if j >= 0 && (j as usize) < items.len() {
                    Ok(std::mem::replace(&mut items[j as usize], v))
                } else {
                    Err(pyrust_core::index_err!(
                        "list assignment index out of range"
                    ))
                }
            });
            if let Some(res) = replaced {
                return Some(res.map(|_old| ()));
            }
        }
        return None;
    }
    if try_exact_dict_set_item(
        &regs[obj as usize],
        &regs[idx as usize],
        &regs[val as usize],
    ) {
        return Some(Ok(()));
    }
    None
}
