// ─── Peephole fusion for `type(x) is T` / `type(x) is not T` (#4154) ─────────

/// Returns `true` when temp register `r` (`>= num_locals`) is provably dead on
/// every path strictly after `after_pc`.
fn type_is_temp_dead_after(
    insns: &[Insn],
    descs: &[InsnDesc],
    is_jump_target: &[bool],
    escaping_temps: &TempBitset,
    num_locals: u32,
    after_pc: usize,
    r: u32,
) -> bool {
    if r < num_locals || escaping_temps.contains((r - num_locals) as usize) {
        return false;
    }
    for idx in (after_pc + 1)..insns.len() {
        if is_jump_target[idx] {
            return true;
        }
        if insn_reads_reg(&insns[idx], descs, r) {
            return false;
        }
        if !matches!(
            insns[idx],
            Insn::MatchClassPositional(_) | Insn::CallInlineBinOp(..)
        ) {
            let mut killed = false;
            for_each_write(&insns[idx], descs, |w| {
                if w == r {
                    killed = true;
                }
            });
            if killed {
                return true;
            }
        }
        if is_terminator(&insns[idx])
            || matches!(insns[idx], Insn::Jump(_) | Insn::RaiseExceptStarResidual(_))
        {
            return true;
        }
    }
    true
}

/// Fuse global `type(arg) is T` / `type(arg) is not T` expressions and
/// conditional branches into [`Insn::TypeIsGlobal`] / [`Insn::TypeIsGlobalJump`]
/// (#4154).
///
/// Runs right after source-table remapping and exception-table construction (and
/// before `pass_rotate_for_loops`) so:
/// - Exact same-line and same-exception-handler checks guarantee 100% CPython
///   traceback line and handler parity.
/// - Compaction updates jump offsets, `exc_table`, `lineno_table`, and
///   `col_table` in lockstep.
/// - Subsequent `pass_rotate_for_loops` still rotates enclosing `for` loops.
fn pass_type_is_fusion(
    mut insns: Vec<Insn>,
    descs: &[InsnDesc],
    names: &[pyrust_core::Symbol],
    num_locals: u32,
    exc_table: &mut Vec<u32>,
    lineno_table: &mut Vec<u32>,
    col_table: &mut Vec<crate::ast::CaretSpan>,
) -> Vec<Insn> {
    let n = insns.len();
    if n < 4 {
        return insns;
    }
    // Same dynamic-handler bail guard as `pass_rotate_for_loops`.
    if exc_table.is_empty()
        && insns
            .iter()
            .any(|insn| matches!(insn, Insn::SetupExcept(_)))
    {
        return insns;
    }
    if !names.iter().any(|name| name.as_str() == "type") {
        return insns;
    }

    // Collect every branch target and exception-handler target.
    let mut is_jump_target = vec![false; n + 1];
    is_jump_target[0] = true;
    for (idx, insn) in insns.iter().enumerate() {
        if let Some(off) = insn_jump_off(insn) {
            let target = (idx as i64 + 1 + i64::from(off)) as usize;
            if target <= n {
                is_jump_target[target] = true;
            }
        }
    }
    for &handler in exc_table.iter() {
        if handler != crate::bytecode::EXC_NO_HANDLER && (handler as usize) <= n {
            is_jump_target[handler as usize] = true;
        }
    }

    // Block-local temp liveness: identify temp registers that may escape across
    // a control-flow or exception edge.
    let mut defined_temps = TempBitset::new();
    let mut escaping_temps = TempBitset::new();
    for (idx, insn) in insns.iter().enumerate() {
        if is_jump_target[idx] {
            defined_temps.clear();
        }
        for_each_read(insn, descs, |r| {
            if r >= num_locals && !defined_temps.contains((r - num_locals) as usize) {
                escaping_temps.insert((r - num_locals) as usize);
            }
        });
        if !matches!(
            insn,
            Insn::DeleteLocal(..) | Insn::MatchClassPositional(_) | Insn::CallInlineBinOp(..)
        ) {
            for_each_write(insn, descs, |w| {
                if w >= num_locals {
                    defined_temps.insert((w - num_locals) as usize);
                }
            });
        }
        if is_terminator(insn) || matches!(insn, Insn::Jump(_) | Insn::RaiseExceptStarResidual(_)) {
            defined_temps.clear();
        }
    }

    let mut keep = vec![true; n];
    let mut fused_any = false;
    let mut i = 0usize;
    while i + 3 < n {
        let Insn::LoadGlobal(call_reg, type_name_idx) = insns[i] else {
            i += 1;
            continue;
        };
        if names
            .get(type_name_idx as usize)
            .is_none_or(|name| name.as_str() != "type")
        {
            i += 1;
            continue;
        }

        // Support both the 5-insn shape (`LoadGlobal type; Move arg; Call 1;
        // LoadGlobal T; BinOp/CmpJump`) and the 4-insn shape when `arg` was
        // already materialized directly in `call_reg + 1`.
        let (has_move, arg_reg, call_idx) = if i + 4 < n
            && let Insn::Move(arg_slot, src) = insns[i + 1]
            && arg_slot == call_reg + 1
            && src != call_reg
            && matches!(insns[i + 2], Insn::Call(c, 1) if c == call_reg)
        {
            (true, src, i + 2)
        } else if matches!(insns[i + 1], Insn::Call(c, 1) if c == call_reg) {
            (false, call_reg + 1, i + 1)
        } else {
            i += 1;
            continue;
        };

        let target_load_idx = call_idx + 1;
        let cmp_idx = call_idx + 2;
        if cmp_idx >= n {
            i += 1;
            continue;
        }
        let Insn::LoadGlobal(target_reg, target_name_idx) = insns[target_load_idx] else {
            i += 1;
            continue;
        };
        if target_reg == call_reg {
            i += 1;
            continue;
        }

        // Reject if any interior instruction is a jump/handler target, or if
        // the sequence spans multiple source lines or exception handlers.
        let mut interior_ok = true;
        for k in (i + 1)..=cmp_idx {
            if is_jump_target[k] {
                interior_ok = false;
                break;
            }
            if !exc_table.is_empty() && exc_table[k] != exc_table[i] {
                interior_ok = false;
                break;
            }
            if !lineno_table.is_empty() && lineno_table[k] != lineno_table[i] {
                interior_ok = false;
                break;
            }
        }
        if !interior_ok {
            i += 1;
            continue;
        }

        let fused = match insns[cmp_idx] {
            Insn::BinOp(dst, lhs, op @ (BinaryOp::Is | BinaryOp::IsNot), rhs)
                if lhs == call_reg && rhs == target_reg =>
            {
                let call_ok = call_reg == dst
                    || type_is_temp_dead_after(
                        &insns,
                        descs,
                        &is_jump_target,
                        &escaping_temps,
                        num_locals,
                        cmp_idx,
                        call_reg,
                    );
                let move_ok = !has_move
                    || (call_reg + 1 == dst)
                    || type_is_temp_dead_after(
                        &insns,
                        descs,
                        &is_jump_target,
                        &escaping_temps,
                        num_locals,
                        cmp_idx,
                        call_reg + 1,
                    );
                let target_ok = target_reg == dst
                    || type_is_temp_dead_after(
                        &insns,
                        descs,
                        &is_jump_target,
                        &escaping_temps,
                        num_locals,
                        cmp_idx,
                        target_reg,
                    );
                if call_ok && move_ok && target_ok {
                    Some(Insn::TypeIsGlobal {
                        dst,
                        arg: arg_reg,
                        type_name_idx,
                        target_name_idx,
                        is_not: matches!(op, BinaryOp::IsNot),
                    })
                } else {
                    None
                }
            }
            Insn::CmpJumpIfFalse(lhs, op @ (BinaryOp::Is | BinaryOp::IsNot), rhs, offset)
                if lhs == call_reg && rhs == target_reg =>
            {
                let call_ok = type_is_temp_dead_after(
                    &insns,
                    descs,
                    &is_jump_target,
                    &escaping_temps,
                    num_locals,
                    cmp_idx,
                    call_reg,
                );
                let move_ok = !has_move
                    || type_is_temp_dead_after(
                        &insns,
                        descs,
                        &is_jump_target,
                        &escaping_temps,
                        num_locals,
                        cmp_idx,
                        call_reg + 1,
                    );
                let target_ok = type_is_temp_dead_after(
                    &insns,
                    descs,
                    &is_jump_target,
                    &escaping_temps,
                    num_locals,
                    cmp_idx,
                    target_reg,
                );
                if call_ok && move_ok && target_ok {
                    // CmpJumpIfFalse(Is) jumps when matched == false;
                    // CmpJumpIfFalse(IsNot) jumps when matched == true.
                    Some(Insn::TypeIsGlobalJump {
                        arg: arg_reg,
                        type_name_idx,
                        target_name_idx,
                        jump_if_match: matches!(op, BinaryOp::IsNot),
                        offset,
                    })
                } else {
                    None
                }
            }
            Insn::CmpJumpIfTrue(lhs, op @ (BinaryOp::Is | BinaryOp::IsNot), rhs, offset)
                if lhs == call_reg && rhs == target_reg =>
            {
                let call_ok = type_is_temp_dead_after(
                    &insns,
                    descs,
                    &is_jump_target,
                    &escaping_temps,
                    num_locals,
                    cmp_idx,
                    call_reg,
                );
                let move_ok = !has_move
                    || type_is_temp_dead_after(
                        &insns,
                        descs,
                        &is_jump_target,
                        &escaping_temps,
                        num_locals,
                        cmp_idx,
                        call_reg + 1,
                    );
                let target_ok = type_is_temp_dead_after(
                    &insns,
                    descs,
                    &is_jump_target,
                    &escaping_temps,
                    num_locals,
                    cmp_idx,
                    target_reg,
                );
                if call_ok && move_ok && target_ok {
                    // CmpJumpIfTrue(Is) jumps when matched == true;
                    // CmpJumpIfTrue(IsNot) jumps when matched == false.
                    Some(Insn::TypeIsGlobalJump {
                        arg: arg_reg,
                        type_name_idx,
                        target_name_idx,
                        jump_if_match: matches!(op, BinaryOp::Is),
                        offset,
                    })
                } else {
                    None
                }
            }
            _ => None,
        };

        if let Some(fused_insn) = fused {
            for k in keep.iter_mut().take(cmp_idx).skip(i) {
                *k = false;
            }
            insns[cmp_idx] = fused_insn;
            if cmp_idx < col_table.len() {
                col_table[cmp_idx] = (0, 0, 0, 0);
            }
            fused_any = true;
            i = cmp_idx + 1;
        } else {
            i += 1;
        }
    }

    if !fused_any {
        return insns;
    }

    // Build old→new index map matching `compact()` so `exc_table`,
    // `lineno_table`, and `col_table` stay 1:1 with the compacted stream.
    let mut to_new = vec![0usize; n + 1];
    let mut cnt = 0usize;
    for idx in 0..n {
        to_new[idx] = cnt;
        if keep[idx] {
            cnt += 1;
        }
    }
    to_new[n] = cnt;

    if !exc_table.is_empty() {
        let mut new_exc = Vec::with_capacity(cnt);
        for (idx, &handler) in exc_table.iter().enumerate() {
            if keep[idx] {
                let remapped = if handler == crate::bytecode::EXC_NO_HANDLER {
                    handler
                } else {
                    to_new[handler as usize] as u32
                };
                new_exc.push(remapped);
            }
        }
        *exc_table = new_exc;
    }
    if !lineno_table.is_empty() {
        let mut new_lines = Vec::with_capacity(cnt);
        for (idx, &line) in lineno_table.iter().enumerate() {
            if keep[idx] {
                new_lines.push(line);
            }
        }
        *lineno_table = new_lines;
    }
    if !col_table.is_empty() {
        let mut new_cols = Vec::with_capacity(cnt);
        for (idx, &col) in col_table.iter().enumerate() {
            if keep[idx] {
                new_cols.push(col);
            }
        }
        *col_table = new_cols;
    }

    compact(insns, &keep)
}
