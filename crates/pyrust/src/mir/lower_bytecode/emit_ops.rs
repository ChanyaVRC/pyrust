//! Instruction-level bytecode emission (`MirInst` -> register `Insn`s).

use smallvec::SmallVec;

use crate::ast::CaretSpan;
use crate::bytecode::insn_meta::{for_each_read, for_each_write};
use crate::bytecode::{Insn, InsnDesc, NO_ARGS_SPLAT, NO_KWARGS, NO_METACLASS, Reg, push_desc};
use crate::value::ValueKind;

use crate::mir::insn_info::materialize_side_effect_insn;
use crate::mir::ir::{MirBlock, MirInst, MirOp, Terminator, Val};

use super::emit::BytecodeEmitter;

impl BytecodeEmitter<'_> {
    pub(super) fn emit_inst(
        &mut self,
        block: &MirBlock,
        i: usize,
        inst: &MirInst,
        inst_pos: usize,
        coalesced_target: Option<Reg>,
        pending_override: &mut Option<(Val, Reg)>,
    ) {
        let ln = inst.lineno;
        let sp = inst.col_span;
        let dst_reg = coalesced_target
            .or_else(|| inst.def.map(|d| self.reg_of(d)))
            .unwrap_or(0);

        match &inst.op {
            MirOp::Const(val) => {
                if val.is_none() {
                    self.emit(Insn::LoadNone(dst_reg), ln, sp);
                } else {
                    let c_idx = self.pool.intern(val.clone());
                    self.emit(Insn::LoadConst(dst_reg, c_idx), ln, sp);
                }
            }
            MirOp::Copy(src) => {
                let sr = self.reg_of(*src);
                if dst_reg != sr {
                    self.emit(Insn::Move(dst_reg, sr), ln, sp);
                }
            }
            MirOp::BinOp {
                op,
                lhs,
                rhs,
                is_inplace,
            } => {
                let lr = self.reg_of(*lhs);
                let op_insn = if *lhs != *rhs
                    && let Some(rv) = self.const_val_of[rhs.0 as usize].clone()
                {
                    if *is_inplace
                        && let ValueKind::Int(n) = rv.kind()
                        && (i16::MIN as i64..=i16::MAX as i64).contains(&n)
                    {
                        Insn::BinOpImm(dst_reg, lr, *op, n as i16, true)
                    } else {
                        let c_idx = self.pool.intern(rv);
                        Insn::BinOpConst(dst_reg, lr, *op, c_idx, *is_inplace)
                    }
                } else {
                    let rr = self.reg_of(*rhs);
                    if *is_inplace {
                        Insn::BinOpInPlace(dst_reg, lr, *op, rr)
                    } else {
                        Insn::BinOp(dst_reg, lr, *op, rr)
                    }
                };
                self.emit(op_insn, ln, sp);
            }
            MirOp::UnaryOp { op, arg } => {
                self.emit(Insn::UnaryOp(dst_reg, *op, self.reg_of(*arg)), ln, sp);
            }
            MirOp::LoadLocal(local_reg) => {
                if dst_reg != *local_reg {
                    self.emit(Insn::Move(dst_reg, *local_reg), ln, sp);
                }
            }
            MirOp::StoreLocal { reg, val } => {
                let sr = self.reg_of(*val);
                if *reg != sr {
                    self.emit(Insn::Move(*reg, sr), ln, sp);
                }
            }
            MirOp::LoadGlobal { name_idx } => {
                self.emit(Insn::LoadGlobal(dst_reg, *name_idx), ln, sp);
            }
            MirOp::StoreGlobal { name_idx, val } => {
                self.emit(Insn::StoreGlobal(*name_idx, self.reg_of(*val)), ln, sp);
            }
            MirOp::LoadCell { cell_idx } => {
                self.emit(Insn::LoadCell(dst_reg, *cell_idx), ln, sp);
            }
            MirOp::StoreCell { cell_idx, val } => {
                self.emit(Insn::StoreCell(*cell_idx, self.reg_of(*val)), ln, sp);
            }
            MirOp::GetAttr { obj, name_idx } => {
                self.emit(Insn::GetAttr(dst_reg, self.reg_of(*obj), *name_idx), ln, sp);
            }
            MirOp::SetAttr { obj, name_idx, val } => {
                self.emit(
                    Insn::SetAttr(self.reg_of(*obj), *name_idx, self.reg_of(*val)),
                    ln,
                    sp,
                );
            }
            MirOp::GetItem { obj, key } => {
                self.emit(
                    Insn::GetItem(dst_reg, self.reg_of(*obj), self.reg_of(*key)),
                    ln,
                    sp,
                );
            }
            MirOp::SetItem { obj, key, val } => {
                self.emit(
                    Insn::SetItem(self.reg_of(*obj), self.reg_of(*key), self.reg_of(*val)),
                    ln,
                    sp,
                );
            }
            MirOp::Call {
                callee,
                args,
                is_memo,
                special_method,
            } => {
                self.emit_call(
                    block,
                    i,
                    inst,
                    inst_pos,
                    *callee,
                    args,
                    *is_memo,
                    *special_method,
                    dst_reg,
                    coalesced_target,
                    pending_override,
                );
            }
            MirOp::BuildTuple(elems) => {
                let block_start_pc = self.block_pc[block.id.0 as usize];
                self.emit_seq_build(block_start_pc, inst_pos, elems, dst_reg, true, ln, sp);
            }
            MirOp::BuildList(elems) => {
                let block_start_pc = self.block_pc[block.id.0 as usize];
                self.emit_seq_build(block_start_pc, inst_pos, elems, dst_reg, false, ln, sp);
            }
            MirOp::SideEffectInsn { insn, uses, defs } => {
                let block_start_pc = self.block_pc[block.id.0 as usize];
                let effective_defs: SmallVec<[Reg; 2]> = if let Some(cr) = coalesced_target {
                    smallvec::smallvec![cr]
                } else {
                    defs.iter().map(|&d| self.reg_of(d)).collect()
                };
                let use_regs: SmallVec<[Reg; 4]> = uses.iter().map(|&u| self.reg_of(u)).collect();
                // `Unpack` whose results were coalesced into consecutive canonical
                // locals writes them in place instead of via a scratch window
                // followed by one `Move` per target. The VM stores only after the
                // whole unpack succeeded and tolerates `src` inside the window.
                if let Insn::Unpack(_, _, n) = insn
                    && let Some(&first) = effective_defs.first()
                    && effective_defs.len() == *n as usize
                    && first as usize + effective_defs.len() <= self.func.num_locals as usize
                    && effective_defs
                        .iter()
                        .enumerate()
                        .all(|(k, &d)| d == first + k as Reg)
                {
                    self.emit(Insn::Unpack(first, use_regs[0], *n), ln, sp);
                    return;
                }
                if self.try_emit_windowed_insn(
                    block_start_pc,
                    inst_pos,
                    insn,
                    uses,
                    &use_regs,
                    &effective_defs,
                    ln,
                    sp,
                ) {
                    return;
                }
                materialize_side_effect_insn(
                    insn,
                    &self.func.descs,
                    &mut self.descs,
                    &use_regs,
                    &effective_defs,
                    self.scratch_base,
                    &mut self.max_reg_used,
                    &mut self.insns,
                    &mut self.lineno_table,
                    &mut self.col_table,
                    ln,
                    sp,
                );
            }
        }
    }

    /// Populate the contiguous scratch window `win_base .. win_base + slot_vals.len()`
    /// with `slot_vals`, retargeting trailing single-use producers
    /// (`LoadConst`, `LoadNone`, `LoadGlobal`, `LoadCell`, `BinOp`, `BinOpConst`,
    /// `BinOpImm`, `UnaryOp`, `GetAttr`, `GetItem`, `FormatValue`) in the current
    /// basic block directly into their target window slots instead of emitting
    /// redundant `Move`s.
    fn emit_window_operands(
        &mut self,
        block_start_pc: usize,
        inst_pos: usize,
        win_base: Reg,
        slot_vals: &[Val],
        ln: u32,
        sp: CaretSpan,
    ) {
        if slot_vals.is_empty() {
            return;
        }
        self.max_reg_used = self.max_reg_used.max(win_base + slot_vals.len() as u32 - 1);

        let mut slot_regs: SmallVec<[Reg; 8]> = SmallVec::with_capacity(slot_vals.len());
        let mut eligible: SmallVec<[bool; 8]> = SmallVec::with_capacity(slot_vals.len());
        for &v in slot_vals {
            let r = self.reg_of(v);
            slot_regs.push(r);
            eligible.push(
                self.use_count[v.0 as usize] == 1
                    && self.end_pos[v.0 as usize] <= inst_pos
                    && r >= self.func.num_locals
                    && r < win_base,
            );
        }

        let mut retargeted: SmallVec<[bool; 8]> = smallvec::smallvec![false; slot_vals.len()];
        let mut retarget_pc: SmallVec<[usize; 8]> =
            smallvec::smallvec![usize::MAX; slot_vals.len()];

        // Walk backward over the trailing run of single-def retargetable
        // producers in the current basic block. Stop at the first
        // non-retargetable instruction (calls, moves, yields, stores, checks,
        // exception boundaries) or at `block_start_pc`.
        //
        // Track every register read or written by instructions strictly after
        // `pc` (`pc + 1 .. self.insns.len()`) using `bytecode::insn_meta` so
        // we never retarget:
        // - a producer whose `old_dst` is read or overwritten later (e.g., an
        //   earlier reused temp sharing the same physical register), or
        // - into a `target_slot` (`win_base + k`) that is read or written by a
        //   later instruction in the suffix.
        let mut suffix_reads: SmallVec<[Reg; 16]> = SmallVec::new();
        let mut suffix_writes: SmallVec<[Reg; 16]> = SmallVec::new();

        let mut pc = self.insns.len();
        while pc > block_start_pc {
            pc -= 1;
            let Some(old_dst) = retargetable_producer_dst(&mut self.insns[pc]).map(|d| *d) else {
                break;
            };
            if old_dst >= win_base {
                break;
            }
            if !suffix_reads.contains(&old_dst)
                && !suffix_writes.contains(&old_dst)
                && let Some(k) = (0..slot_regs.len()).find(|&k| {
                    eligible[k]
                        && !retargeted[k]
                        && slot_regs[k] == old_dst
                        && !suffix_reads.contains(&(win_base + k as Reg))
                        && !suffix_writes.contains(&(win_base + k as Reg))
                })
            {
                let target_slot = win_base + k as Reg;
                *retargetable_producer_dst(&mut self.insns[pc]).unwrap() = target_slot;
                retargeted[k] = true;
                retarget_pc[k] = pc;
                // Record `old_dst` as written too so any earlier reused temp
                // writing `old_dst` cannot falsely match.
                if !suffix_writes.contains(&old_dst) {
                    suffix_writes.push(old_dst);
                }
            }
            for_each_read(&self.insns[pc], &self.descs, |r| {
                if !suffix_reads.contains(&r) {
                    suffix_reads.push(r);
                }
            });
            for_each_write(&self.insns[pc], &self.descs, |w| {
                if !suffix_writes.contains(&w) {
                    suffix_writes.push(w);
                }
            });
        }

        // Compute the pure non-raising suffix (`LoadConst`/`LoadNone`) at the end
        // of the current block. Non-retargeted `Move`s for earlier slots can be
        // inserted before later-slot retargeted pure loads so the emitted stream
        // keeps canonical slot order (matching downstream peepholes such as
        // `pass_inline_leaf_binop`) without ever hoisting a `Move` before a
        // potentially raising `LoadGlobal`/`LoadCell`.
        let mut pure_tail_start = self.insns.len();
        while pure_tail_start > block_start_pc
            && matches!(
                self.insns[pure_tail_start - 1],
                Insn::LoadConst(..) | Insn::LoadNone(..)
            )
        {
            pure_tail_start -= 1;
        }

        for (k, &sr) in slot_regs.iter().enumerate() {
            if retargeted[k] {
                continue;
            }
            let dr = win_base + k as Reg;
            if dr == sr {
                continue;
            }
            let insert_at = retarget_pc[k + 1..]
                .iter()
                .copied()
                .filter(|&p| p != usize::MAX && p >= pure_tail_start)
                .min()
                .filter(|&p| {
                    !self.insns[p..].iter().any(|insn| match insn {
                        Insn::LoadConst(d, _) | Insn::LoadNone(d) => *d == sr,
                        _ => true,
                    })
                });
            if let Some(pos) = insert_at {
                self.insns.insert(pos, Insn::Move(dr, sr));
                self.lineno_table.insert(pos, ln);
                self.col_table.insert(pos, sp);
                for p in &mut retarget_pc {
                    if *p != usize::MAX && *p >= pos {
                        *p += 1;
                    }
                }
            } else {
                self.emit(Insn::Move(dr, sr), ln, sp);
            }
        }
    }

    /// Populate a contiguous read-only operand window for `slot_vals` / `slot_regs`.
    ///
    /// When the operands already occupy consecutive registers (`r, r + 1, ...`),
    /// reuse `r` directly in place with zero `Move`s and zero scratch growth.
    /// Otherwise populate `self.scratch_base ..` via [`Self::emit_window_operands`].
    #[allow(clippy::too_many_arguments)]
    fn emit_read_window_or_reuse(
        &mut self,
        block_start_pc: usize,
        inst_pos: usize,
        slot_vals: &[Val],
        slot_regs: &[Reg],
        ln: u32,
        sp: CaretSpan,
    ) -> Reg {
        debug_assert_eq!(slot_vals.len(), slot_regs.len());
        if is_contiguous_window(slot_regs) {
            return slot_regs[0];
        }
        let base = self.scratch_base;
        self.emit_window_operands(block_start_pc, inst_pos, base, slot_vals, ln, sp);
        base
    }

    /// Populate two contiguous read-only operand windows `(regs_a, regs_b)`
    /// belonging to a single instruction (`MakeFunction` or `MakeClass`).
    ///
    /// - Any window that is already contiguous (and allowed in place) is reused
    ///   directly with zero `Move`s.
    /// - When only one window needs materialization, it targets `self.scratch_base`
    ///   without disturbing the in-place window (all SSA registers lie below
    ///   `self.scratch_base`, and any value shared across both windows has
    ///   `use_count >= 2` so `emit_window_operands` will not retarget it).
    /// - When both windows need materialization, `combined_vals` (`[vals_a..., vals_b...]`)
    ///   is emitted in a single `emit_window_operands` call at `self.scratch_base`
    ///   so trailing loads across both windows can retarget in one pass.
    #[allow(clippy::too_many_arguments)]
    fn emit_dual_read_windows(
        &mut self,
        block_start_pc: usize,
        inst_pos: usize,
        combined_vals: &[Val],
        regs_a: &[Reg],
        regs_b: &[Reg],
        allow_in_place_b: bool,
        ln: u32,
        sp: CaretSpan,
    ) -> (Reg, Reg) {
        let len_a = regs_a.len();
        let len_b = regs_b.len();
        debug_assert_eq!(combined_vals.len(), len_a + len_b);
        let a_in_place = len_a == 0 || is_contiguous_window(regs_a);
        let b_in_place = len_b == 0 || (allow_in_place_b && is_contiguous_window(regs_b));
        match (a_in_place, b_in_place) {
            (true, true) => (
                if len_a == 0 {
                    self.scratch_base
                } else {
                    regs_a[0]
                },
                if len_b == 0 {
                    self.scratch_base
                } else {
                    regs_b[0]
                },
            ),
            (true, false) => {
                let base_a = if len_a == 0 {
                    self.scratch_base
                } else {
                    regs_a[0]
                };
                let base_b = self.scratch_base;
                self.emit_window_operands(
                    block_start_pc,
                    inst_pos,
                    base_b,
                    &combined_vals[len_a..],
                    ln,
                    sp,
                );
                (base_a, base_b)
            }
            (false, true) => {
                let base_a = self.scratch_base;
                self.emit_window_operands(
                    block_start_pc,
                    inst_pos,
                    base_a,
                    &combined_vals[..len_a],
                    ln,
                    sp,
                );
                let base_b = if len_b == 0 {
                    self.scratch_base
                } else {
                    regs_b[0]
                };
                (base_a, base_b)
            }
            (false, false) => {
                let base = self.scratch_base;
                self.emit_window_operands(block_start_pc, inst_pos, base, combined_vals, ln, sp);
                (base, base + len_a as Reg)
            }
        }
    }

    /// Lower windowed `SideEffectInsn`s (`CallMethod`, `CallKw`, `CallMethodKw`,
    /// `CallSuperMethod`, `CallExArgs`, `BuildConstKeyDict`, `BuildDict`,
    /// `BuildString`, `BuildSlice`, `GetSlice`, `MakeFunction`, `MakeClass`)
    /// using in-place contiguous window reuse and [`Self::emit_window_operands`]
    /// so trailing single-use producers write directly into the window without
    /// redundant `Move`s.
    #[allow(clippy::too_many_arguments)]
    fn try_emit_windowed_insn(
        &mut self,
        block_start_pc: usize,
        inst_pos: usize,
        insn: &Insn,
        uses: &[Val],
        use_regs: &[Reg],
        effective_defs: &[Reg],
        ln: u32,
        sp: CaretSpan,
    ) -> bool {
        match insn {
            Insn::CallMethod {
                name_idx, nargs, ..
            } => {
                debug_assert_eq!(uses.len(), 1 + *nargs as usize);
                let obj = use_regs[0];
                let args_base = self.scratch_base;
                self.emit_window_operands(block_start_pc, inst_pos, args_base, &uses[1..], ln, sp);
                self.emit(
                    Insn::CallMethod {
                        dst: effective_defs[0],
                        obj,
                        name_idx: *name_idx,
                        args_base,
                        nargs: *nargs,
                    },
                    ln,
                    sp,
                );
                true
            }
            Insn::CallKw {
                total,
                nkw,
                kwnames_idx,
                ..
            } => {
                debug_assert_eq!(uses.len(), 1 + *total as usize);
                let b = self.scratch_base;
                self.emit_window_operands(block_start_pc, inst_pos, b, uses, ln, sp);
                self.emit(
                    Insn::CallKw {
                        func: b,
                        total: *total,
                        nkw: *nkw,
                        kwnames_idx: *kwnames_idx,
                    },
                    ln,
                    sp,
                );
                let dst = effective_defs[0];
                if dst != b {
                    self.emit(Insn::Move(dst, b), ln, sp);
                }
                true
            }
            Insn::CallMethodKw(desc_idx) => {
                let mut desc = *self.func.descs[*desc_idx as usize].as_call_method_kw();
                debug_assert_eq!(uses.len(), 1 + desc.total as usize);
                let args_base = self.scratch_base;
                self.emit_window_operands(block_start_pc, inst_pos, args_base, &uses[1..], ln, sp);
                desc.dst = effective_defs[0];
                desc.obj = use_regs[0];
                desc.args_base = args_base;
                let new_idx = push_desc(&mut self.descs, InsnDesc::CallMethodKw(desc));
                self.emit(Insn::CallMethodKw(new_idx), ln, sp);
                true
            }
            Insn::CallSuperMethod(desc_idx) => {
                let mut desc = *self.func.descs[*desc_idx as usize].as_call_super_method();
                debug_assert_eq!(uses.len(), 2 + desc.nargs as usize);
                let args_base = self.scratch_base;
                self.emit_window_operands(block_start_pc, inst_pos, args_base, &uses[2..], ln, sp);
                desc.dst = effective_defs[0];
                desc.func = use_regs[0];
                desc.recv = use_regs[1];
                desc.args_base = args_base;
                let new_idx = push_desc(&mut self.descs, InsnDesc::CallSuperMethod(desc));
                self.emit(Insn::CallSuperMethod(new_idx), ln, sp);
                true
            }
            Insn::CallExArgs(desc_idx) => {
                let mut desc = *self.func.descs[*desc_idx as usize].as_call_ex_args();
                let win_len = 1 + desc.npos as usize + desc.nkw as usize;
                let b = self.scratch_base;
                self.emit_window_operands(block_start_pc, inst_pos, b, &uses[..win_len], ln, sp);
                let mut cursor = win_len;
                if desc.args_splat != NO_ARGS_SPLAT {
                    desc.args_splat = use_regs[cursor];
                    cursor += 1;
                }
                if desc.kwargs != NO_KWARGS {
                    desc.kwargs = use_regs[cursor];
                    cursor += 1;
                }
                debug_assert_eq!(cursor, uses.len());
                desc.func = b;
                let new_idx = push_desc(&mut self.descs, InsnDesc::CallExArgs(desc));
                self.emit(Insn::CallExArgs(new_idx), ln, sp);
                let dst = effective_defs[0];
                if dst != b {
                    self.emit(Insn::Move(dst, b), ln, sp);
                }
                true
            }
            Insn::BuildConstKeyDict { template_idx, .. } => {
                let new_desc = self.func.descs[*template_idx as usize].clone();
                let n = new_desc.as_const_key_dict().keys.len();
                debug_assert_eq!(uses.len(), n);
                let val_base = self.emit_read_window_or_reuse(
                    block_start_pc,
                    inst_pos,
                    uses,
                    use_regs,
                    ln,
                    sp,
                );
                let new_idx = push_desc(&mut self.descs, new_desc);
                self.emit(
                    Insn::BuildConstKeyDict {
                        dst: effective_defs[0],
                        val_base,
                        template_idx: new_idx,
                    },
                    ln,
                    sp,
                );
                true
            }
            Insn::BuildDict(_, _, n, key_kind_hint) => {
                debug_assert_eq!(uses.len(), (*n as usize) * 2);
                let base = self.emit_read_window_or_reuse(
                    block_start_pc,
                    inst_pos,
                    uses,
                    use_regs,
                    ln,
                    sp,
                );
                self.emit(
                    Insn::BuildDict(effective_defs[0], base, *n, *key_kind_hint),
                    ln,
                    sp,
                );
                true
            }
            Insn::BuildString(_, _, n) => {
                debug_assert_eq!(uses.len(), *n as usize);
                let base = self.emit_read_window_or_reuse(
                    block_start_pc,
                    inst_pos,
                    uses,
                    use_regs,
                    ln,
                    sp,
                );
                self.emit(Insn::BuildString(effective_defs[0], base, *n), ln, sp);
                true
            }
            Insn::BuildSlice(_, _) => {
                debug_assert_eq!(uses.len(), 3);
                let base = self.emit_read_window_or_reuse(
                    block_start_pc,
                    inst_pos,
                    uses,
                    use_regs,
                    ln,
                    sp,
                );
                self.emit(Insn::BuildSlice(effective_defs[0], base), ln, sp);
                true
            }
            Insn::GetSlice(_, _, _) => {
                debug_assert_eq!(uses.len(), 4);
                let base = self.emit_read_window_or_reuse(
                    block_start_pc,
                    inst_pos,
                    &uses[1..],
                    &use_regs[1..],
                    ln,
                    sp,
                );
                self.emit(Insn::GetSlice(effective_defs[0], use_regs[0], base), ln, sp);
                true
            }
            Insn::MakeFunction(desc_idx) => {
                let mut desc = *self.func.descs[*desc_idx as usize].as_make_function();
                let defs_len = desc.defs_n as usize;
                let annots_len = desc.annots_n as usize;
                debug_assert_eq!(uses.len(), defs_len + annots_len);
                let (defs_base, annots_base) = self.emit_dual_read_windows(
                    block_start_pc,
                    inst_pos,
                    uses,
                    &use_regs[..defs_len],
                    &use_regs[defs_len..],
                    true,
                    ln,
                    sp,
                );
                desc.dst = effective_defs[0];
                desc.defs_base = defs_base;
                desc.annots_base = annots_base;
                let new_idx = push_desc(&mut self.descs, InsnDesc::MakeFunction(desc));
                self.emit(Insn::MakeFunction(new_idx), ln, sp);
                true
            }
            Insn::MakeClass(desc_idx) => {
                let mut desc = *self.func.descs[*desc_idx as usize].as_make_class();
                let mut cursor = 0usize;
                if desc.meta_reg != NO_METACLASS {
                    desc.meta_reg = use_regs[0];
                    cursor = 1;
                }
                let bases_len = desc.bases_n as usize;
                let kwarg_len = desc.kwarg_n as usize;
                debug_assert_eq!(uses.len(), cursor + bases_len + kwarg_len);
                let bases_regs = &use_regs[cursor..cursor + bases_len];
                let kwarg_regs = &use_regs[cursor + bases_len..];
                // `exec_make_class[_meta]` clones kwarg slots directly without
                // `vm_read`, so only reuse temp kwarg windows (`>= num_locals`)
                // in place and copy local slots via `Move`.
                let allow_kwarg_in_place = kwarg_regs
                    .first()
                    .is_some_and(|&r| r >= self.func.num_locals);
                let (bases_base, kwarg_base) = self.emit_dual_read_windows(
                    block_start_pc,
                    inst_pos,
                    &uses[cursor..],
                    bases_regs,
                    kwarg_regs,
                    allow_kwarg_in_place,
                    ln,
                    sp,
                );
                desc.dst = effective_defs[0];
                desc.bases_base = bases_base;
                desc.kwarg_base = kwarg_base;
                let new_idx = push_desc(&mut self.descs, InsnDesc::MakeClass(desc));
                self.emit(Insn::MakeClass(new_idx), ln, sp);
                true
            }
            _ => false,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_call(
        &mut self,
        block: &MirBlock,
        i: usize,
        inst: &MirInst,
        inst_pos: usize,
        callee: Val,
        args: &[Val],
        is_memo: bool,
        special_method: Option<Val>,
        dst_reg: Reg,
        coalesced_target: Option<Reg>,
        pending_override: &mut Option<(Val, Reg)>,
    ) {
        let ln = inst.lineno;
        let sp = inst.col_span;
        let callee_r = self.reg_of(callee);
        let argc = args.len() as u8;
        let can_reuse_in_place = callee_r >= self.func.num_locals
            && self.end_pos[callee.0 as usize] <= inst_pos
            && args
                .iter()
                .enumerate()
                .all(|(ai, &a)| self.reg_of(a) == callee_r + 1 + ai as u32);

        let base = if can_reuse_in_place {
            callee_r
        } else {
            let block_start_pc = self.block_pc[block.id.0 as usize];
            let b = self.scratch_base;
            let mut slot_vals: SmallVec<[Val; 8]> = SmallVec::with_capacity(1 + args.len());
            slot_vals.push(callee);
            slot_vals.extend_from_slice(args);
            self.emit_window_operands(block_start_pc, inst_pos, b, &slot_vals, ln, sp);
            b
        };

        // The special method's own register lies below `scratch_base` and
        // outside the window (it is live at the call alongside every window
        // value), so neither window path above can clobber it.
        let call_insn = if let Some(method) = special_method {
            Insn::CallSpecialForWith {
                func: base,
                method: self.reg_of(method),
                argc,
            }
        } else if is_memo {
            Insn::CallMemo(base, argc)
        } else {
            Insn::Call(base, argc)
        };
        self.emit(call_insn, ln, sp);

        if let Some(call_def) = inst.def
            && self.use_count[call_def.0 as usize] > 0
            && dst_reg != base
        {
            let next_emitting = block.instrs[i + 1..]
                .iter()
                .find(|ni| !self.is_noop_inst(ni));
            let can_forward_base = coalesced_target.is_none()
                && self.use_count[call_def.0 as usize] == 1
                && match next_emitting {
                    Some(ni) => {
                        let mut uses_call = false;
                        ni.for_each_use(|u| {
                            if u == call_def {
                                uses_call = true;
                            }
                        });
                        uses_call
                            && matches!(
                                ni.op,
                                MirOp::BinOp { .. }
                                    | MirOp::UnaryOp { .. }
                                    | MirOp::StoreLocal { .. }
                                    | MirOp::StoreGlobal { .. }
                                    | MirOp::StoreCell { .. }
                                    | MirOp::GetAttr { .. }
                                    | MirOp::SetAttr { .. }
                                    | MirOp::GetItem { .. }
                                    | MirOp::SetItem { .. }
                            )
                    }
                    None => {
                        // Only forward directly into `Branch` when the branch
                        // carries the same (or unset) line number as the call:
                        // this preserves exact `sys.settrace` line transitions
                        // for multi-line conditions and avoids exposing stale
                        // `elif` branch `term_lineno` values before direct
                        // source-table tracking (#4185) lands.
                        matches!(block.term, Terminator::Return(rv) if rv == call_def)
                            || (matches!(
                                block.term,
                                Terminator::Branch { cond, .. } if cond == call_def
                            ) && (block.term_lineno == 0 || block.term_lineno == inst.lineno))
                    }
                };
            if can_forward_base {
                *pending_override = Some((call_def, base));
            } else {
                self.emit(Insn::Move(dst_reg, base), ln, sp);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_seq_build(
        &mut self,
        block_start_pc: usize,
        inst_pos: usize,
        elems: &[Val],
        dst_reg: Reg,
        is_tuple: bool,
        ln: u32,
        sp: CaretSpan,
    ) {
        let n = elems.len() as u32;
        let base = self.scratch_base;
        self.emit_window_operands(block_start_pc, inst_pos, base, elems, ln, sp);
        let insn = if is_tuple {
            Insn::BuildTuple(dst_reg, base, n)
        } else {
            Insn::BuildList(dst_reg, base, n)
        };
        self.emit(insn, ln, sp);
    }
}

/// Return a mutable reference to the single destination register of a trailing
/// instruction eligible for backward window retargeting, or `None` if the
/// instruction is not in the retargetable producer set.
#[inline]
fn retargetable_producer_dst(insn: &mut Insn) -> Option<&mut Reg> {
    match insn {
        Insn::LoadConst(d, _)
        | Insn::LoadNone(d)
        | Insn::LoadGlobal(d, _)
        | Insn::LoadCell(d, _)
        | Insn::BinOp(d, _, _, _)
        | Insn::BinOpConst(d, _, _, _, _)
        | Insn::BinOpImm(d, _, _, _, _)
        | Insn::UnaryOp(d, _, _)
        | Insn::GetAttr(d, _, _)
        | Insn::GetItem(d, _, _)
        | Insn::FormatValue(d, _) => Some(d),
        _ => None,
    }
}

#[inline]
fn is_contiguous_window(regs: &[Reg]) -> bool {
    !regs.is_empty()
        && regs
            .iter()
            .enumerate()
            .all(|(k, &r)| r == regs[0] + k as Reg)
}
