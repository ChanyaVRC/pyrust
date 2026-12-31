// Cold/slow VM opcode dispatcher and helpers: collection builders, call-splat
// accumulators, formatting, class/function/PEP-695 creation, imports, and REPL.

#[inline(always)]
fn vm_pool_get<'a, T>(pool: &'a [T], idx: u16, tag: &str) -> Result<&'a T> {
    pool.get(idx as usize).ok_or_else(|| {
        PyError::runtime(format!(
            "bytecode error: {} index {} out of range (pool size {})",
            tag,
            idx,
            pool.len()
        ))
    })
}

/// A `del` runs the finalizers of what it released at once: record its line
/// (`pc` is one past the instruction) so a warning they issue -- `unclosed
/// file` (issue #4044) -- or frame inspection inside `__del__` / weakref
/// callbacks / custom namespace `__delitem__` names the `del` statement.
#[cold]
#[inline(never)]
fn vm_mark_deleting_line(code: &crate::bytecode::FnCode, pc: usize) {
    let line = code.line_at(pc.wrapping_sub(1));
    if line != 0 {
        pyrust_core::set_current_vm_line(line);
    }
}

/// Hook bits under which dropping a local or cell binding can execute
/// Python-observable code (`__del__`, weakref callbacks, or frame/trace/profile
/// /monitoring hooks). When all of these are clear, `DeleteLocal` and
/// `DeleteCell` cannot run user code or expose `current_vm_line` (#4122).
const VM_DELETE_LINE_HOOK_MASK: u8 =
    VM_HOOK_SAFEPOINT | VM_HOOK_FINALIZER_ARMED | VM_HOOK_FRAME_EVENTS;

impl Interpreter {
    /// Out-of-line dispatcher for all cold/slow VM opcodes.
    ///
    /// Keeping these arms outside `run_bytecode_inner_impl` shrinks the hot
    /// dispatch loop's stack frame and I-cache footprint while preserving exact
    /// error propagation and jump/yield semantics.
    #[allow(clippy::too_many_arguments)]
    #[cold]
    #[inline(never)]
    fn exec_cold_insn(
        &mut self,
        insn: &crate::bytecode::Insn,
        code: &crate::bytecode::FnCode,
        regs: &mut RegSlice,
        cells: CellSlice,
        pc: usize,
        num_locals: crate::bytecode::Reg,
        exc_handlers: &ExcHandlersBuf,
        exc_ctx_frame_base: usize,
        exc_saved_active_frame_base: usize,
    ) -> Result<ColdInsnOutcome> {
        use crate::bytecode::Insn;
        // Fast lane for PEP 3110 `except E as e:` cleanup (`DeleteLocal(..., false)`)
        // in a hook-free function frame (#4232): skip `exec_cold_control_insn`,
        // `exec_cold_match_insn`, `code.names` lookup, and `delete_local_binding`.
        if let Insn::DeleteLocal(reg, name_idx, raise_if_missing) = insn {
            if !*raise_if_missing
                && self.vm_hooks_flags & VM_DELETE_LINE_HOOK_MASK == 0
                && self
                    .vm_frame_views
                    .last()
                    .is_some_and(|view| view.kind() == crate::interpreter::FrameKind::Function)
            {
                regs[*reg as usize] = Value::unset();
                return Ok(ColdInsnOutcome::Continue);
            }
            if self.vm_hooks_flags & VM_DELETE_LINE_HOOK_MASK != 0 {
                vm_mark_deleting_line(code, pc);
            }
            self.delete_local_binding(code, regs, *reg, *name_idx, *raise_if_missing)?;
            return Ok(ColdInsnOutcome::Continue);
        }
        if let Some(outcome) = self.exec_cold_control_insn(
            insn,
            code,
            regs,
            pc,
            num_locals,
            exc_handlers,
            exc_ctx_frame_base,
            exc_saved_active_frame_base,
        )? {
            return Ok(outcome);
        }
        if self.exec_cold_match_insn(insn, code, regs, num_locals)? {
            return Ok(ColdInsnOutcome::Continue);
        }
        match insn {
            // ── Cold loads / namespace / attribute / type-param ──────────
            Insn::DeleteItem(obj, idx) => {
                self.exec_delete_item(regs, num_locals, *obj, *idx)?;
            }
            Insn::LoadClassName(dst, local, name_idx) => {
                regs[*dst as usize] = self.load_class_name(code, regs, *local, *name_idx)?;
            }
            Insn::DeleteCell(cell_idx, raise_if_missing) => {
                if self.vm_hooks_flags & VM_DELETE_LINE_HOOK_MASK != 0 {
                    vm_mark_deleting_line(code, pc);
                }
                self.exec_delete_cell(code, cells, *cell_idx, *raise_if_missing)?;
            }
            Insn::LoadClassDeref(dst, cell_idx) => {
                regs[*dst as usize] = self.load_class_deref(code, cells, *cell_idx)?;
            }
            Insn::ImportFromAttr(dst, mod_reg, name_idx) => {
                regs[*dst as usize] =
                    self.exec_import_from_attr(regs, *mod_reg, *name_idx, code, num_locals)?;
            }
            Insn::DeleteAttr(obj, name_idx) => {
                self.exec_delete_attr(regs, *obj, *name_idx, code, num_locals)?;
            }
            Insn::SetTypeVarAttr(obj, name_idx, val) => {
                Self::exec_set_typevar_attr(regs, *obj, *name_idx, *val, code, num_locals)?;
            }
            Insn::DeleteName(name_idx) => {
                vm_mark_deleting_line(code, pc);
                self.exec_delete_name(code, *name_idx)?;
            }
            Insn::PushTypeParamEnv => self.push_type_parameter_scope(),
            Insn::PopTypeParamEnv => self.pop_type_parameter_scope(),
            Insn::DeleteLocal(..) => unreachable!("DeleteLocal handled on early fast lane"),
            Insn::SyncModuleGlobal(reg, name_idx) => {
                self.sync_module_global_binding(code, regs, *reg, *name_idx)?;
            }
            Insn::DeleteModuleGlobal(name_idx) => {
                vm_mark_deleting_line(code, pc);
                self.delete_module_global_binding(code, *name_idx)?;
            }

            // ── Splat calls (keyword calls are hot arms, #3591) ──────────
            Insn::CallExArgs(desc_idx) => {
                let desc = code.descs[*desc_idx as usize].as_call_ex_args();
                regs[desc.func as usize] = if desc.args_splat == crate::bytecode::NO_ARGS_SPLAT {
                    self.exec_call_ex(
                        regs,
                        code,
                        pc,
                        desc.func,
                        desc.npos,
                        desc.kwargs,
                        num_locals,
                    )?
                } else {
                    self.exec_call_ex_args(
                        regs,
                        code,
                        pc,
                        desc.func,
                        desc.npos,
                        desc.nkw,
                        desc.kwnames_idx,
                        desc.args_splat,
                        desc.kwargs,
                        num_locals,
                    )?
                };
            }
            Insn::CallMethodExpanded(desc_idx) => {
                let desc = code.descs[*desc_idx as usize].as_call_method_expanded();
                regs[desc.dst as usize] = self.exec_call_method_expanded(
                    regs,
                    num_locals,
                    desc.dst,
                    desc.obj,
                    desc.name_idx,
                    desc.pos_list,
                    desc.kw_dict,
                    code,
                    pc - 1,
                )?;
            }

            // ── Collection builders & formatting ─────────────────────────
            // The tracked-container builders poll for a due automatic
            // collection (U14e): the core constructors that track them cannot
            // reach the interpreter's hook byte.
            Insn::BuildListReserve(dst, src) => {
                regs[*dst as usize] = Self::exec_build_list_reserve(regs, *src, num_locals)?;
                self.poll_gc_due();
            }
            Insn::BuildDictReserve(dst, src) => {
                regs[*dst as usize] = Self::exec_build_dict_reserve(regs, *src, num_locals)?;
                self.poll_gc_due();
            }
            Insn::BuildSlice(dst, base) => {
                regs[*dst as usize] = Self::exec_build_slice(regs, *base, num_locals)?;
            }
            Insn::SetAdd(set_reg, val_reg) => {
                self.exec_set_add(regs, *set_reg, *val_reg, num_locals)?;
            }
            Insn::SumStep(cell_reg, val_reg) => {
                let cell = vm_read(regs, *cell_reg, num_locals)?;
                let val = vm_read(regs, *val_reg, num_locals)?;
                self.sum_cell_step(&cell, val)?;
            }
            Insn::ListExtend(list_reg, src_reg) => {
                self.exec_list_extend(regs, *list_reg, *src_reg, num_locals)?;
            }
            Insn::ListExtendCall(desc_idx) => {
                let desc = code.descs[*desc_idx as usize].as_list_extend_call();
                self.exec_list_extend_call(
                    regs, desc.list, desc.src, &desc.name, code, num_locals,
                )?;
            }
            Insn::DictUpdate(dict_reg, src_reg) => {
                self.exec_dict_update(regs, *dict_reg, *src_reg, num_locals)?;
            }
            Insn::DictMergeKwCall(desc_idx) => {
                let desc = code.descs[*desc_idx as usize].as_dict_merge_kw_call();
                self.exec_dict_merge_kw_call(
                    regs, desc.dict, desc.src, &desc.name, code, num_locals,
                )?;
            }
            Insn::SetItemKwCall(desc_idx) => {
                let desc = code.descs[*desc_idx as usize].as_set_item_kw_call();
                self.exec_set_item_kw_call(
                    regs, desc.dict, desc.key, desc.val, &desc.name, code, num_locals,
                )?;
            }

            // ── Function / Class / PEP 695 / Import / REPL ───────────────
            Insn::MakeFunction(desc_idx) => {
                let desc = code.descs[*desc_idx as usize].as_make_function();
                regs[desc.dst as usize] = self.exec_make_function(
                    code,
                    regs,
                    cells,
                    num_locals,
                    desc.proto_idx,
                    desc.defs_base,
                    desc.annots_base,
                )?;
                self.poll_gc_due();
            }
            Insn::MakeClass(desc_idx) => {
                let desc = code.descs[*desc_idx as usize].as_make_class();
                regs[desc.dst as usize] = if desc.meta_reg == crate::bytecode::NO_METACLASS {
                    self.exec_make_class(
                        code,
                        regs,
                        cells,
                        num_locals,
                        desc.proto_idx,
                        desc.bases_base,
                        desc.bases_n,
                        desc.name_idx,
                        desc.kwarg_base,
                        desc.kwarg_n,
                    )?
                } else {
                    self.exec_make_class_meta(
                        code,
                        regs,
                        cells,
                        num_locals,
                        desc.proto_idx,
                        desc.bases_base,
                        desc.bases_n,
                        desc.name_idx,
                        desc.kwarg_base,
                        desc.kwarg_n,
                        desc.meta_reg,
                    )?
                };
                self.poll_gc_due();
            }
            Insn::MakeTypeVar(dst, name_idx, kind) => {
                regs[*dst as usize] = Self::exec_make_typevar(code, *name_idx, *kind)?;
            }
            Insn::MakeTypeAlias(dst, name_idx, value_reg, params_reg) => {
                regs[*dst as usize] = self.exec_make_type_alias(
                    regs,
                    *name_idx,
                    *value_reg,
                    *params_reg,
                    code,
                    num_locals,
                )?;
            }
            Insn::ImportModule(dst, name_idx) => {
                regs[*dst as usize] = self.exec_import_module(code, *name_idx)?;
            }
            Insn::ImportStar(mod_reg) => {
                self.exec_import_star(regs, num_locals, *mod_reg)?;
            }
            Insn::PrintExpr(src) => {
                self.exec_print_expr(regs, *src, num_locals)?;
            }
            Insn::RecordClassStore(slot) => self.record_class_namespace_store(regs, *slot)?,
            Insn::RecordClassDel(slot) => self.record_class_namespace_delete(*slot)?,
            _ => unreachable!("hot VM opcode dispatched in run_bytecode_inner_impl"),
        }
        Ok(ColdInsnOutcome::Continue)
    }

    #[inline(never)]
    fn exec_build_list(
        regs: &RegSlice,
        base: crate::bytecode::Reg,
        n: u32,
        num_locals: crate::bytecode::Reg,
    ) -> Result<Value> {
        if n == 0 {
            return Ok(Value::list_empty());
        }
        Value::list_with_capacity(n as usize, |items| {
            for i in 0..n {
                items.push(vm_read(regs, base + i, num_locals)?);
            }
            Ok(())
        })
    }

    fn exec_build_list_reserve(
        regs: &RegSlice,
        src: crate::bytecode::Reg,
        num_locals: crate::bytecode::Reg,
    ) -> Result<Value> {
        let src_val = vm_read(regs, src, num_locals)?;
        let cap = list_reserve_hint(&src_val);
        Ok(Value::list_build_with(cap, |_| {}))
    }

    fn exec_build_dict_reserve(
        regs: &RegSlice,
        src: crate::bytecode::Reg,
        num_locals: crate::bytecode::Reg,
    ) -> Result<Value> {
        let src_val = vm_read(regs, src, num_locals)?;
        let cap = dict_reserve_hint(&src_val, Self::dict_view_backing_len(&src_val));
        Value::dict_presized_with(0, true, |dict| {
            if cap != 0 {
                dict.reserve_entry_storage(cap);
            }
            Ok(())
        })
    }

    #[inline(never)]
    fn exec_build_string(
        regs: &RegSlice,
        base: crate::bytecode::Reg,
        n: u8,
        num_locals: crate::bytecode::Reg,
    ) -> Result<Value> {
        build_string_fast(regs, base, n, num_locals)
    }

    #[inline(never)]
    fn exec_build_tuple(
        regs: &RegSlice,
        base: crate::bytecode::Reg,
        n: u32,
        num_locals: crate::bytecode::Reg,
    ) -> Result<Value> {
        // Small tuples (#3822): build the inline `SmallTuple1/2/3` straight
        // from the register window, without the intermediate `Vec`.
        if (1..=3).contains(&n) {
            let all: &[Value] = regs;
            let window = &all[base as usize..(base + n) as usize];
            if !window.iter().any(Value::is_unset) {
                return Ok(Value::tuple_from_slice(window));
            }
        }
        let mut items = Vec::with_capacity(n as usize);
        for i in 0..n {
            items.push(vm_read(regs, base + i, num_locals)?);
        }
        Ok(Value::tuple(items))
    }

    #[inline(never)]
    fn exec_format_value(
        &mut self,
        regs: &RegSlice,
        src: crate::bytecode::Reg,
        num_locals: crate::bytecode::Reg,
    ) -> Result<Value> {
        let slot = &regs[src as usize];
        if !slot.is_unset() && slot.is_str() {
            return Ok(slot.clone_inline_fast());
        }
        let val = vm_read(regs, src, num_locals)?;
        self.format_value_default(&val)
    }

    #[inline(never)]
    fn exec_format_value_spec(
        &mut self,
        regs: &RegSlice,
        src: crate::bytecode::Reg,
        spec_r: crate::bytecode::Reg,
        code: &crate::bytecode::FnCode,
        site_pc: usize,
        num_locals: crate::bytecode::Reg,
    ) -> Result<Value> {
        let val = vm_read(regs, src, num_locals)?;
        let spec_val = vm_read(regs, spec_r, num_locals)?;
        self.format_value_spec_cached(&val, &spec_val, &code.fmt_spec_cache, site_pc)
    }

    fn exec_build_slice(
        regs: &RegSlice,
        base: crate::bytecode::Reg,
        num_locals: crate::bytecode::Reg,
    ) -> Result<Value> {
        let start = vm_read(regs, base, num_locals)?;
        let stop = vm_read(regs, base + 1, num_locals)?;
        let step = vm_read(regs, base + 2, num_locals)?;
        let lo = if start.is_none() { None } else { Some(start) };
        let hi = if stop.is_none() { None } else { Some(stop) };
        let st = if step.is_none() { None } else { Some(step) };
        Ok(make_slice_value(lo, hi, st))
    }

    fn exec_build_dict(
        &mut self,
        regs: &RegSlice,
        base: crate::bytecode::Reg,
        n: u32,
        key_kind_hint: crate::bytecode::DictKeyKindHint,
        num_locals: crate::bytecode::Reg,
    ) -> Result<Value> {
        let unicode_only = match key_kind_hint {
            crate::bytecode::DictKeyKindHint::Unicode => true,
            crate::bytecode::DictKeyKindHint::General => false,
            crate::bytecode::DictKeyKindHint::Unknown => {
                let mut unicode_only = true;
                for offset in 0..n {
                    let key_reg = base + offset * 2;
                    let key = &regs[key_reg as usize];
                    if key.is_unset() {
                        let _ = vm_read(regs, key_reg, num_locals)?;
                        unreachable!("vm_read returned an unset register");
                    }
                    if !key.is_str() {
                        unicode_only = false;
                        break;
                    }
                }
                unicode_only
            }
        };
        let pairs = (0..n).map(|offset| {
            let key = vm_read(regs, base + offset * 2, num_locals)?;
            let value = vm_read(regs, base + offset * 2 + 1, num_locals)?;
            Ok((key, value))
        });
        self.dict_from_value_pairs(n as usize, unicode_only, pairs)
    }

    #[inline(never)]
    fn exec_build_dict_insn(
        &mut self,
        regs: &mut RegSlice,
        code: &crate::bytecode::FnCode,
        insn: &crate::bytecode::Insn,
    ) -> Result<()> {
        let num_locals = code.num_locals;
        match insn {
            crate::bytecode::Insn::BuildConstKeyDict {
                dst,
                val_base,
                template_idx,
            } => {
                let template = code.descs[*template_idx as usize].as_const_key_dict();
                let all: &[Value] = regs;
                let start = *val_base as usize;
                let end = start + template.keys.len();
                let values = &all[start..end];
                for (offset, val) in values.iter().enumerate() {
                    if val.is_unset() {
                        let _ = vm_read(regs, *val_base + offset as u32, num_locals)?;
                        unreachable!("vm_read returned an unset register");
                    }
                }
                let dict =
                    Value::dict_const_str_keys(&template.keys, values, template.all_distinct);
                regs[*dst as usize] = dict;
                Ok(())
            }
            crate::bytecode::Insn::BuildDict(dst, base, n, key_kind_hint) => {
                if *n == 0 {
                    regs[*dst as usize] = Value::dict_empty_pooled();
                    return Ok(());
                }
                if *key_kind_hint != crate::bytecode::DictKeyKindHint::Unicode {
                    let all: &[Value] = regs;
                    let start = *base as usize;
                    let end = start + (*n as usize) * 2;
                    let window = &all[start..end];
                    let all_inline_int = window.as_chunks::<2>().0.iter().all(|[k, v]| {
                        !k.is_unset() && k.as_inline_int().is_some() && !v.is_unset()
                    });
                    if all_inline_int {
                        let dict = Value::dict_from_inline_int_pairs(window);
                        regs[*dst as usize] = dict;
                        return Ok(());
                    }
                }
                let dict = self.exec_build_dict(regs, *base, *n, *key_kind_hint, num_locals)?;
                regs[*dst as usize] = dict;
                Ok(())
            }
            _ => unreachable!("exec_build_dict_insn called for non-dict-build insn"),
        }
    }

    fn exec_set_add(
        &mut self,
        regs: &RegSlice,
        set_reg: crate::bytecode::Reg,
        val_reg: crate::bytecode::Reg,
        num_locals: crate::bytecode::Reg,
    ) -> Result<()> {
        let set = vm_read(regs, set_reg, num_locals)?;
        let val = vm_read(regs, val_reg, num_locals)?;
        self.set_insert_value(&set, val)
    }

    fn exec_list_extend(
        &mut self,
        regs: &RegSlice,
        list_reg: crate::bytecode::Reg,
        src_reg: crate::bytecode::Reg,
        num_locals: crate::bytecode::Reg,
    ) -> Result<()> {
        let list = vm_read(regs, list_reg, num_locals)?;
        let src_val = vm_read(regs, src_reg, num_locals)?;
        self.extend_list_accumulator(&list, &src_val)
    }

    fn exec_list_extend_call(
        &mut self,
        regs: &RegSlice,
        list: crate::bytecode::Reg,
        src: crate::bytecode::Reg,
        name: &crate::bytecode::KwCallName,
        code: &crate::bytecode::FnCode,
        num_locals: crate::bytecode::Reg,
    ) -> Result<()> {
        let list_val = vm_read(regs, list, num_locals)?;
        let src_val = vm_read(regs, src, num_locals)?;
        if let Err(error) = self.extend_list_accumulator(&list_val, &src_val) {
            let error = star_operand_error(&src_val, error, || {
                self.kwcall_func_name(regs, num_locals, name, code)
            });
            return Err(error);
        }
        Ok(())
    }

    fn exec_dict_update(
        &mut self,
        regs: &RegSlice,
        dict_reg: crate::bytecode::Reg,
        src_reg: crate::bytecode::Reg,
        num_locals: crate::bytecode::Reg,
    ) -> Result<()> {
        let dict = vm_read(regs, dict_reg, num_locals)?;
        let src_val = vm_read(regs, src_reg, num_locals)?;
        self.update_dict_accumulator(&dict, &src_val)
    }

    fn exec_dict_merge_kw_call(
        &mut self,
        regs: &RegSlice,
        dict: crate::bytecode::Reg,
        src: crate::bytecode::Reg,
        name: &crate::bytecode::KwCallName,
        code: &crate::bytecode::FnCode,
        num_locals: crate::bytecode::Reg,
    ) -> Result<()> {
        let src_val = vm_read(regs, src, num_locals)?;
        let dict_val = regs[dict as usize]
            .as_some()
            .cloned()
            .unwrap_or(Value::none());
        match self.merge_kwcall_mapping(&dict_val, &src_val)? {
            KwCallMappingMerge::Complete => Ok(()),
            KwCallMappingMerge::Duplicate(keyword) => {
                let fname = self.kwcall_func_name(regs, num_locals, name, code);
                Err(duplicate_keyword_error(fname.as_deref(), &keyword))
            }
            KwCallMappingMerge::NotMapping => {
                let fname = self.kwcall_func_name(regs, num_locals, name, code);
                Err(keyword_mapping_operand_error(fname.as_deref(), &src_val))
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn exec_set_item_kw_call(
        &mut self,
        regs: &RegSlice,
        dict: crate::bytecode::Reg,
        key: crate::bytecode::Reg,
        val: crate::bytecode::Reg,
        name: &crate::bytecode::KwCallName,
        code: &crate::bytecode::FnCode,
        num_locals: crate::bytecode::Reg,
    ) -> Result<()> {
        let key_val = vm_read(regs, key, num_locals)?;
        let val_val = vm_read(regs, val, num_locals)?;
        let dict_val = regs[dict as usize]
            .as_some()
            .cloned()
            .unwrap_or(Value::none());
        if let Some(kw) = self.set_kwcall_value(&dict_val, &key_val, val_val)? {
            let fname = self.kwcall_func_name(regs, num_locals, name, code);
            return Err(duplicate_keyword_error(fname.as_deref(), &kw));
        }
        Ok(())
    }

    /// `GetAttrForWith`: resolve a `with` / `async with` / `async for` protocol
    /// method.  Shares `GetAttr`'s per-site inline cache (the site is an
    /// attr-cache site, #3422), so a warm `with cm:` rebinds the cached
    /// `__enter__` / `__exit__` without the generic lookup.  Any lookup failure
    /// becomes the protocol's `TypeError`, exactly as before; an unset `obj`
    /// register still reports its own error.
    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    fn exec_get_attr_for_with(
        &mut self,
        regs: &mut RegSlice,
        dst: crate::bytecode::Reg,
        obj: crate::bytecode::Reg,
        name_idx: u16,
        proto: u8,
        code: &crate::bytecode::FnCode,
        pc: usize,
        num_locals: crate::bytecode::Reg,
    ) -> Result<()> {
        vm_pool_get(&code.names, name_idx, "name")?;
        if self
            .exec_get_attr(regs, code, pc, dst, obj, name_idx, num_locals)
            .is_err()
        {
            // A failed lookup never writes `dst`, so `obj` is intact here (an
            // unset register raises its own error from this read).
            let obj_val = vm_read(regs, obj, num_locals)?;
            return Err(Self::protocol_attr_type_error(&obj_val, proto));
        }
        Ok(())
    }

    /// Generic form of `Insn::CallSpecialForWith` (#4033): exactly the plain
    /// `Insn::Call(func_reg, argc)` arm, reporting like a trampoline entry so
    /// the dispatch loop finishes it with `tramp_finish!` (a non-trampolined
    /// call's result is already in `R[func_reg]` on `Fallback`).
    ///
    /// `resolved` is the function a resolved `LoadSpecialForWith` loaded when
    /// the inline trampoline entry declined (a `try` around the call, a
    /// generator, `*args`, ...): it is first bound to its receiver in
    /// `R[func_reg]`, giving the bound method `GetAttrForWith` would have
    /// produced, so the call that follows is the one the unfused pair made.
    /// A resolved `*args` method first tries the variadic trampoline with the
    /// receiver, the step that bound method's route would take, so a hit
    /// still allocates no `BoundMethod`.
    ///
    /// The compiler emits `argc` 0 (`__enter__`) or 3 (`__exit__`), so the
    /// `Call` arm's one- and two-argument builtin, `next(...)`, and `type(x)`
    /// shortcuts never apply and are left out; every other step is the `Call`
    /// arm's, in its order. Out of line so the dispatch loop keeps one inline
    /// copy of the plain-call ladder.
    #[inline(never)]
    fn vm_exec_call_special_generic(
        &mut self,
        code: &crate::bytecode::FnCode,
        func_reg: crate::bytecode::Reg,
        resolved: Option<Rc<pyrust_core::UserFunction>>,
        argc: u8,
        st: &mut UnwindState,
    ) -> Result<TrampEnter<()>> {
        debug_assert!(
            argc != 1 && argc != 2,
            "CallSpecialForWith carries __enter__ (0) or __exit__ (3) arguments"
        );
        let num_locals = *st.num_locals;
        let call_site_pc = st.pc.wrapping_sub(1);
        let func = func_reg as usize;
        if let Some(function) = resolved {
            let receiver = st.regs[func]
                .as_some()
                .and_then(Value::as_py_instance_rc)
                .map(Rc::clone);
            debug_assert!(
                receiver.is_some(),
                "a resolved LoadSpecialForWith leaves its receiver in R[func]"
            );
            if let Some(receiver) = receiver {
                // A `*args` special method (`def __exit__(self, *a)`) never
                // fits the fixed-arity trampoline; the bound-method route
                // below would enter the variadic trampoline with this same
                // receiver, so enter it first and skip the `BoundMethod`.
                if Self::has_variadic_param(&function) {
                    let recv = Value::py_instance(Rc::clone(&receiver));
                    match self.vm_tramp_try_variadic(
                        func_reg,
                        &function,
                        Some(recv),
                        func_reg + 1,
                        argc,
                        st,
                    )? {
                        TrampEnter::Fallback(()) => {}
                        entered => return Ok(entered),
                    }
                }
                st.regs[func] = Value::bound_method(function, receiver);
            }
        }
        if st.regs[func].is_unset() {
            if let Err(err) = vm_read(st.regs, func_reg, num_locals) {
                return Ok(TrampEnter::VmErr(err));
            }
            unreachable!();
        }
        let user_function = match st.regs[func].kind() {
            ValueKind::UserFunction(f) => Some(Rc::clone(f)),
            _ => None,
        };
        if let Some(f) = user_function {
            let f = match self.vm_tramp_try_user_fn(func_reg, argc, f, st)? {
                TrampEnter::Fallback(f) => f,
                TrampEnter::Entered => return Ok(TrampEnter::Entered),
                TrampEnter::UnwindErr(err) => return Ok(TrampEnter::UnwindErr(err)),
                TrampEnter::VmErr(err) => return Ok(TrampEnter::VmErr(err)),
            };
            if Self::has_variadic_param(&f) {
                match self.vm_tramp_try_variadic(func_reg, &f, None, func_reg + 1, argc, st)? {
                    TrampEnter::Fallback(()) => {}
                    entered => return Ok(entered),
                }
            }
            let result = if Self::is_varargs_positional_callee(&f) {
                self.call_varargs_positional_from_regs(
                    st.regs,
                    num_locals,
                    func_reg,
                    argc,
                    &f,
                    None,
                    code,
                    call_site_pc,
                )
            } else {
                self.call_positional_cached(
                    st.regs,
                    num_locals,
                    func_reg,
                    argc,
                    Value::user_function(f),
                    code,
                    call_site_pc,
                    PositionalCallCacheProbe::Probed(BuiltinCallProbe::Uncacheable),
                )
            };
            return Ok(Self::vm_store_special_call_result(st, func, result));
        }
        let bound_state_ptr = if self.vm_hooks_flags & VM_HOOK_FRAME_EVENTS == 0 {
            match st.regs[func].kind() {
                ValueKind::BuiltinObject { state, .. } => Some(Rc::as_ptr(state)),
                _ => None,
            }
        } else {
            None
        };
        if let Some(state_ptr) = bound_state_ptr {
            use super::fast_path::BoundObjectCallOutcome;

            match self.try_exec_bound_object_call(
                st.regs,
                num_locals,
                func_reg,
                argc,
                state_ptr,
                code,
                call_site_pc,
            ) {
                Ok(BoundObjectCallOutcome::Done(value)) => {
                    return Ok(Self::vm_store_special_call_result(st, func, Ok(value)));
                }
                Err(error) => {
                    return Ok(Self::vm_store_special_call_result(st, func, Err(error)));
                }
                Ok(BoundObjectCallOutcome::GenSend | BoundObjectCallOutcome::Miss) => {}
            }
        }
        let probe = {
            let function = &st.regs[func];
            let profile_disabled = self.vm_hooks_flags & VM_HOOK_PROFILE == 0;
            let argument_base = func + 1;
            let argument_end = argument_base + argc as usize;
            match Self::probe_builtin_vectorcall(
                code,
                call_site_pc,
                function,
                &(**st.regs)[argument_base..argument_end],
            ) {
                BuiltinCallProbe::Vector(dispatch) if profile_disabled => {
                    PlainCallProbe::Fast(dispatch)
                }
                cache_probe => PlainCallProbe::Slow {
                    function: function.clone(),
                    cache_probe: if profile_disabled {
                        cache_probe
                    } else {
                        BuiltinCallProbe::Uncacheable
                    },
                },
            }
        };
        let (func_val, cache_probe) = match probe {
            PlainCallProbe::Fast(dispatch) => {
                let base = func + 1;
                let result = dispatch(self, &(**st.regs)[base..(base + argc as usize)]);
                return Ok(Self::vm_store_special_call_result(st, func, result));
            }
            PlainCallProbe::Slow {
                function,
                cache_probe,
            } => (function, cache_probe),
        };
        if let ValueKind::BoundMethod { function, receiver } = func_val.kind()
            && vm_tramp_arity_may_fit(function.trampoline_arity.get(), (argc as usize) + 1)
        {
            let f = Rc::clone(function);
            let recv = Value::py_instance(Rc::clone(receiver));
            match self.vm_tramp_try_method(func_reg, &f, recv, func_reg + 1, argc, st)? {
                TrampEnter::Fallback(()) => {}
                entered => return Ok(entered),
            }
        }
        if let BuiltinCallProbe::PlainClass(plan) = &cache_probe
            && !plan.is_allocation_only()
            && let ValueKind::PyClass(class) = func_val.kind()
        {
            match self.vm_tramp_try_plain_class_init(func_reg, argc, class, plan, st)? {
                TrampEnter::Fallback(()) => {}
                entered => return Ok(entered),
            }
        }
        if let ValueKind::BoundMethod { function, receiver } = func_val.kind()
            && Self::has_variadic_param(function)
        {
            let f = Rc::clone(function);
            let recv = Value::py_instance(Rc::clone(receiver));
            match self.vm_tramp_try_variadic(func_reg, &f, Some(recv), func_reg + 1, argc, st)? {
                TrampEnter::Fallback(()) => {}
                entered => return Ok(entered),
            }
        }
        if let ValueKind::BoundMethod { function, receiver } = func_val.kind()
            && Self::is_varargs_positional_callee(function)
        {
            let f = Rc::clone(function);
            let recv = Value::py_instance(Rc::clone(receiver));
            let result = self.call_varargs_positional_from_regs(
                st.regs,
                num_locals,
                func_reg,
                argc,
                &f,
                Some(&recv),
                code,
                call_site_pc,
            );
            return Ok(Self::vm_store_special_call_result(st, func, result));
        }
        let result = self.call_positional_cached(
            st.regs,
            num_locals,
            func_reg,
            argc,
            func_val,
            code,
            call_site_pc,
            PositionalCallCacheProbe::Probed(cache_probe),
        );
        Ok(Self::vm_store_special_call_result(st, func, result))
    }

    /// Store a finished `CallSpecialForWith` call's result in `R[func]`, or
    /// hand its error to the dispatch loop's `vm_try!` path, exactly where the
    /// plain `Call` arm writes or raises it.
    #[inline(always)]
    fn vm_store_special_call_result(
        st: &mut UnwindState,
        func: usize,
        result: Result<Value>,
    ) -> TrampEnter<()> {
        match result {
            Ok(value) => {
                st.regs[func] = value;
                TrampEnter::Fallback(())
            }
            Err(err) => TrampEnter::VmErr(err),
        }
    }

    fn exec_import_from_attr(
        &mut self,
        regs: &RegSlice,
        mod_reg: crate::bytecode::Reg,
        name_idx: u16,
        code: &crate::bytecode::FnCode,
        num_locals: crate::bytecode::Reg,
    ) -> Result<Value> {
        let mod_val = vm_read(regs, mod_reg, num_locals)?;
        let name = vm_pool_get(&code.names, name_idx, "name")?;
        self.import_from_attribute(&mod_val, name)
    }

    fn exec_delete_attr(
        &mut self,
        regs: &RegSlice,
        obj: crate::bytecode::Reg,
        name_idx: u16,
        code: &crate::bytecode::FnCode,
        num_locals: crate::bytecode::Reg,
    ) -> Result<()> {
        let obj_val = vm_read(regs, obj, num_locals)?;
        let name = vm_pool_get(&code.names, name_idx, "name")?;
        self.delete_attr(obj_val, name)
    }

    fn exec_set_typevar_attr(
        regs: &RegSlice,
        obj: crate::bytecode::Reg,
        name_idx: u16,
        val: crate::bytecode::Reg,
        code: &crate::bytecode::FnCode,
        num_locals: crate::bytecode::Reg,
    ) -> Result<()> {
        let obj_val = vm_read(regs, obj, num_locals)?;
        let val = vm_read(regs, val, num_locals)?;
        let name = vm_pool_get(&code.names, name_idx, "name")?;
        initialize_typevar_attr(&obj_val, name, val);
        Ok(())
    }

    fn exec_make_typevar(
        code: &crate::bytecode::FnCode,
        name_idx: u16,
        kind: crate::ast::TypeParamKind,
    ) -> Result<Value> {
        let name_val = vm_pool_get(&code.consts, name_idx, "const")?;
        make_type_param_from_syntax(name_val, kind)
    }

    fn exec_make_type_alias(
        &mut self,
        regs: &RegSlice,
        name_idx: u16,
        value_reg: crate::bytecode::Reg,
        params_reg: crate::bytecode::Reg,
        code: &crate::bytecode::FnCode,
        num_locals: crate::bytecode::Reg,
    ) -> Result<Value> {
        let name_val = vm_pool_get(&code.consts, name_idx, "const")?;
        let value_val = vm_read(regs, value_reg, num_locals)?;
        let params_val = vm_read(regs, params_reg, num_locals)?;
        self.register_class_annotation_evaluator(&value_val, regs);
        let module_name = self.defining_module_name()?;
        make_type_alias_from_syntax(name_val, value_val, params_val, module_name)
    }

    fn exec_import_module(
        &mut self,
        code: &crate::bytecode::FnCode,
        name_idx: u16,
    ) -> Result<Value> {
        let name = vm_pool_get(&code.names, name_idx, "name")?;
        self.load_import_module(name)
    }

    fn exec_print_expr(
        &mut self,
        regs: &RegSlice,
        src: crate::bytecode::Reg,
        num_locals: crate::bytecode::Reg,
    ) -> Result<()> {
        let val = vm_read(regs, src, num_locals)?;
        let sys_mod = self.load_module("sys")?;
        let displayhook = match self.get_attr(&sys_mod, "displayhook") {
            Ok(v) => v,
            Err(ref e) if e.class_name_is("AttributeError") => {
                return Err(PyError::runtime("lost sys.displayhook".to_string()));
            }
            Err(e) => return Err(e),
        };
        self.call_function_expanded(
            displayhook,
            &[crate::interpreter::ExpandedCallArg {
                name: None,
                value: val,
            }],
        )?;
        Ok(())
    }
}
