// ─── CmpJump fusion ────────────────────────────────────────────────────────────

/// Fuse a comparison result into the following conditional jump:
/// - `BinOp(r, lhs, op, rhs) + JumpIfFalse(r, k)` → `CmpJumpIfFalse(lhs, op, rhs, k)`
/// - `BinOp(r, lhs, op, rhs) + JumpIfTrue(r, k)`  → `CmpJumpIfTrue(lhs, op, rhs, k)`
/// - `BinOpConst(r, lhs, op, c) + JumpIfFalse(r, k)` → `CmpJumpIfFalseConst(lhs, op, c, k)`
/// - `BinOpConst(r, lhs, op, c) + JumpIfTrue(r, k)`  → `CmpJumpIfTrueConst(lhs, op, c, k)`
///
/// Only fuses when `r >= num_locals` (temp register — not a named local).
///
/// ## Jump-target guard (issue #2088)
///
/// The `JumpIfFalse(r, k)` at `i+1` is replaced *in place* by a `CmpJump…` that
/// **recomputes** `lhs op rhs` instead of merely testing the already-computed
/// register `r`.  That is only sound when control reaches `i+1` exclusively by
/// falling through from the `BinOp` at `i`.  If another instruction *jumps to*
/// `i+1`, that incoming edge expected the original `JumpIfFalse` to test `r`
/// (e.g. an `and`/`or` short-circuit jump that lands on the trailing
/// conditional jump to re-use its still-false LHS result).  Recomputing
/// `lhs op rhs` on that path produces the wrong branch decision.  So we skip
/// fusion whenever `i+1` is the target of any jump.
/// Whether `insn` unconditionally overwrites its destination register(s) when
/// executed without raising (used to compute liveness kill masks for
/// [`pass_cmpjump_fusion`]).
#[inline]
fn cmpjump_is_unconditional_writer(insn: &Insn) -> bool {
    !matches!(
        insn,
        Insn::ForIter(..)
            | Insn::ForIterBack(..)
            | Insn::ForIterBackInt(..)
            | Insn::MatchExceptStar(..)
            | Insn::MatchClassPositional(_)
            | Insn::GetItemSeqIntOrExit(..)
            | Insn::LenSeqOrExit(..)
            | Insn::CallInlineBinOp(..)
    )
}

/// Whether the VM's fused `CmpJump*` fast path can decide `lhs <op> rhs` for
/// the common operand shapes (int-int, plus float arithmetic) without calling
/// the generic binary-op evaluator.
///
/// Fusing an op without such a path is a pessimisation: the fused instruction
/// drops to the cold slow path on every execution, whereas the unfused
/// `BinOp` + `JumpIfFalse` pair keeps the `BinOp` fast paths (`//`, `<<`,
/// `>>`, `/` measured 2-3x slower fused, #3562).
fn cmpjump_op_has_fast_path(op: BinaryOp) -> bool {
    matches!(
        op,
        BinaryOp::Eq
            | BinaryOp::Ne
            | BinaryOp::Lt
            | BinaryOp::Le
            | BinaryOp::Gt
            | BinaryOp::Ge
            | BinaryOp::Is
            | BinaryOp::IsNot
            | BinaryOp::In
            | BinaryOp::NotIn
            | BinaryOp::Add
            | BinaryOp::Sub
            | BinaryOp::Mul
            | BinaryOp::Mod
            | BinaryOp::BitAnd
            | BinaryOp::BitOr
            | BinaryOp::BitXor
    )
}

#[inline]
fn cmpjump_match_candidate(
    first: &Insn,
    second: &Insn,
    num_locals: u32,
) -> Option<(u32, i32, Insn)> {
    match (first, second) {
        (Insn::BinOpConst(r, lhs, op, c, _), Insn::JumpIfFalse(cond, k))
            if *r == *cond && *r >= num_locals && cmpjump_op_has_fast_path(*op) =>
        {
            Some((*r, *k, Insn::CmpJumpIfFalseConst(*lhs, *op, *c, *k)))
        }
        (Insn::BinOpConst(r, lhs, op, c, _), Insn::JumpIfTrue(cond, k))
            if *r == *cond && *r >= num_locals && cmpjump_op_has_fast_path(*op) =>
        {
            Some((*r, *k, Insn::CmpJumpIfTrueConst(*lhs, *op, *c, *k)))
        }
        (Insn::BinOp(r, lhs, op, rhs), Insn::JumpIfFalse(cond, k))
            if *r == *cond && *r >= num_locals && cmpjump_op_has_fast_path(*op) =>
        {
            Some((*r, *k, Insn::CmpJumpIfFalse(*lhs, *op, *rhs, *k)))
        }
        (Insn::BinOp(r, lhs, op, rhs), Insn::JumpIfTrue(cond, k))
            if *r == *cond && *r >= num_locals && cmpjump_op_has_fast_path(*op) =>
        {
            Some((*r, *k, Insn::CmpJumpIfTrue(*lhs, *op, *rhs, *k)))
        }
        _ => None,
    }
}

fn pass_cmpjump_fusion(
    insns: Vec<Insn>,
    locs: &mut SourceLocs,
    descs: &[InsnDesc],
    num_locals: u32,
) -> Vec<Insn> {
    let n = insns.len();
    if n < 2 {
        return insns;
    }

    // Zero-allocation fast path when no `(BinOp | BinOpConst) + JumpIf*` pair exists.
    let has_any_candidate = insns
        .windows(2)
        .any(|w| cmpjump_match_candidate(&w[0], &w[1], num_locals).is_some());
    if !has_any_candidate {
        return insns;
    }

    let mut transformed = insns;

    // Indices that are the target of some (forward or backward) jump.  The
    // trailing conditional jump of a fusion candidate must not be such a target.
    let mut is_jump_target_buf = InlineBoolBuf::new(n, false);
    let is_jump_target = &mut is_jump_target_buf.as_mut_slice()[..n];
    for (idx, insn) in transformed.iter().enumerate() {
        if let Some(k) = insn_jump_off(insn) {
            let target = idx as i64 + 1 + k as i64;
            if target >= 0 && (target as usize) < n {
                is_jump_target[target as usize] = true;
            }
        }
    }

    struct CmpJumpCandidate {
        pc: usize,
        reg: u32,
        target_pc: Option<usize>,
        new_insn: Insn,
        cand_reg_idx: usize,
    }

    let mut candidates: Vec<CmpJumpCandidate> = Vec::new();
    let mut reg_to_cand_idx: HashMap<u32, usize> = HashMap::new();
    let mut cand_regs: Vec<u32> = Vec::new();
    let mut i = 0;
    while i + 1 < n {
        if !is_jump_target[i + 1]
            && let Some((reg, k, new_insn)) =
                cmpjump_match_candidate(&transformed[i], &transformed[i + 1], num_locals)
        {
            let target_i64 = i as i64 + 2 + i64::from(k);
            let target_pc =
                (target_i64 >= 0 && (target_i64 as usize) < n).then_some(target_i64 as usize);
            let cand_reg_idx = *reg_to_cand_idx.entry(reg).or_insert_with(|| {
                let idx = cand_regs.len();
                cand_regs.push(reg);
                idx
            });
            candidates.push(CmpJumpCandidate {
                pc: i,
                reg,
                target_pc,
                new_insn,
                cand_reg_idx,
            });
            i += 2;
            continue;
        }
        i += 1;
    }
    if candidates.is_empty() {
        return transformed;
    }

    // Fast O(N) read-count check: if a candidate register `reg` is read only
    // once in the entire function (namely by `JumpIf*(reg, k)` at `pc + 1`,
    // which is not a jump target so any loop back-edge must pass through `pc`
    // and overwrite `reg` first), `reg` is provably dead on both outgoing edges
    // without building a CFG.
    let mut read_counts = vec![0u32; cand_regs.len()];
    for insn in &transformed {
        for_each_read(insn, descs, |r| {
            if let Some(&idx) = reg_to_cand_idx.get(&r) {
                read_counts[idx] = read_counts[idx].saturating_add(1);
            }
        });
    }

    let mut cand_is_dead = vec![false; candidates.len()];
    let mut multi_read_regs: Vec<u32> = Vec::new();
    let mut reg_to_multi_bit: HashMap<u32, usize> = HashMap::new();
    for (ci, cand) in candidates.iter().enumerate() {
        if read_counts[cand.cand_reg_idx] == 1 {
            cand_is_dead[ci] = true;
        } else if let std::collections::hash_map::Entry::Vacant(e) =
            reg_to_multi_bit.entry(cand.reg)
        {
            let bit = multi_read_regs.len();
            e.insert(bit);
            multi_read_regs.push(cand.reg);
        }
    }

    // For candidate registers read more than once (e.g. reused temp registers
    // across assertions or loops), compute exact backward CFG liveness in a
    // single O(N) chunked-u64 bitset pass instead of 2× O(N) BFS per candidate.
    // Because `transformed[pc + 1]` is always a conditional jump (ends its
    // basic block), both `pc + 2` and `target_pc` are basic-block leaders, so
    // each liveness query is an O(1) bit lookup in `live_in[block]`.
    if !multi_read_regs.is_empty() {
        let has_except = transformed
            .iter()
            .any(|ins| matches!(ins, Insn::SetupExcept(_)));
        let handler_stacks = if has_except {
            analyze_active_handler_stacks(&transformed)
        } else {
            Some(Vec::new())
        };

        let mut is_leader_buf = InlineBoolBuf::new(n, false);
        let is_leader = &mut is_leader_buf.as_mut_slice()[..n];
        is_leader[0] = true;
        for (pc, insn) in transformed.iter().enumerate() {
            if is_jump_target[pc] {
                is_leader[pc] = true;
            }
            if insn_ends_basic_block(insn) && pc + 1 < n {
                is_leader[pc + 1] = true;
            }
            if has_except && insn_may_raise(insn) {
                if let Some(stacks) = &handler_stacks {
                    if let Some(Some(active)) = stacks.get(pc)
                        && !active.is_empty()
                    {
                        if pc + 1 < n {
                            is_leader[pc + 1] = true;
                        }
                        for &h in active {
                            if h < n {
                                is_leader[h] = true;
                            }
                        }
                    }
                } else if pc + 1 < n {
                    is_leader[pc + 1] = true;
                }
            }
        }

        let mut blocks: Vec<(usize, usize)> = Vec::new();
        let mut pc_to_block = vec![0usize; n];
        let mut start = 0usize;
        for (pc, &leader) in is_leader.iter().enumerate() {
            if pc > 0 && leader {
                blocks.push((start, pc));
                start = pc;
            }
            pc_to_block[pc] = blocks.len();
        }
        blocks.push((start, n));
        let num_blocks = blocks.len();

        let mut normal_succs: Vec<Vec<usize>> = vec![Vec::new(); num_blocks];
        let mut exc_succs: Vec<Vec<usize>> = vec![Vec::new(); num_blocks];
        let mut preds: Vec<Vec<usize>> = vec![Vec::new(); num_blocks];
        let add_edge =
            |from: usize, to: usize, dst: &mut Vec<Vec<usize>>, preds: &mut Vec<Vec<usize>>| {
                if !dst[from].contains(&to) {
                    dst[from].push(to);
                    if !preds[to].contains(&from) {
                        preds[to].push(from);
                    }
                }
            };

        for (b, &(_, b_end)) in blocks.iter().enumerate() {
            let last_pc = b_end - 1;
            let last_insn = &transformed[last_pc];
            if !matches!(last_insn, Insn::SetupExcept(_))
                && let Some(off) = insn_jump_off(last_insn)
            {
                let target = last_pc as i64 + 1 + i64::from(off);
                if target >= 0 && (target as usize) < n {
                    add_edge(
                        b,
                        pc_to_block[target as usize],
                        &mut normal_succs,
                        &mut preds,
                    );
                }
                if matches!(last_insn, Insn::ForIterBackInt(..)) {
                    let next_target = target + 1;
                    if next_target >= 0 && (next_target as usize) < n {
                        add_edge(
                            b,
                            pc_to_block[next_target as usize],
                            &mut normal_succs,
                            &mut preds,
                        );
                    }
                }
            }
            let falls_through = !matches!(last_insn, Insn::Jump(_)) && !is_terminator(last_insn);
            if falls_through && b_end < n {
                add_edge(b, pc_to_block[b_end], &mut normal_succs, &mut preds);
            }
            if has_except
                && insn_may_raise(last_insn)
                && let Some(stacks) = &handler_stacks
                && let Some(Some(active)) = stacks.get(last_pc)
            {
                for &h in active {
                    if h < n {
                        add_edge(b, pc_to_block[h], &mut exc_succs, &mut preds);
                    }
                }
            }
        }

        let mut body_use = vec![0u64; num_blocks];
        let mut body_def = vec![0u64; num_blocks];
        let mut last_use = vec![0u64; num_blocks];
        let mut last_def = vec![0u64; num_blocks];
        let mut live_in = vec![0u64; num_blocks];
        let mut in_wl = vec![false; num_blocks];
        let mut wl: std::collections::VecDeque<usize> = std::collections::VecDeque::new();

        for chunk_start in (0..multi_read_regs.len()).step_by(64) {
            let chunk_len = (multi_read_regs.len() - chunk_start).min(64);
            let chunk_all_mask = if chunk_len == 64 {
                u64::MAX
            } else {
                (1u64 << chunk_len) - 1
            };
            let bit_for = |r: u32| -> Option<u64> {
                let idx = *reg_to_multi_bit.get(&r)?;
                if idx >= chunk_start && idx < chunk_start + chunk_len {
                    Some(1u64 << (idx - chunk_start))
                } else {
                    None
                }
            };

            for (b, &(b_start, b_end)) in blocks.iter().enumerate() {
                let last_pc = b_end - 1;
                let mut b_use = 0u64;
                let mut b_def = 0u64;
                for insn in &transformed[b_start..last_pc] {
                    for_each_read(insn, descs, |r| {
                        if let Some(bit) = bit_for(r)
                            && (b_def & bit) == 0
                        {
                            b_use |= bit;
                        }
                    });
                    if cmpjump_is_unconditional_writer(insn) {
                        for_each_write(insn, descs, |w| {
                            if let Some(bit) = bit_for(w) {
                                b_def |= bit;
                            }
                        });
                    }
                }
                let last_insn = &transformed[last_pc];
                let mut l_use =
                    if has_except && handler_stacks.is_none() && insn_may_raise(last_insn) {
                        chunk_all_mask
                    } else {
                        0u64
                    };
                for_each_read(last_insn, descs, |r| {
                    if let Some(bit) = bit_for(r) {
                        l_use |= bit;
                    }
                });
                let mut l_def = 0u64;
                if cmpjump_is_unconditional_writer(last_insn) {
                    for_each_write(last_insn, descs, |w| {
                        if let Some(bit) = bit_for(w) {
                            l_def |= bit;
                        }
                    });
                }
                body_use[b] = b_use;
                body_def[b] = b_def;
                last_use[b] = l_use;
                last_def[b] = l_def;
                live_in[b] = 0;
                in_wl[b] = true;
            }

            wl.clear();
            for b in (0..num_blocks).rev() {
                wl.push_back(b);
            }
            while let Some(b) = wl.pop_front() {
                in_wl[b] = false;
                let mut normal_out = 0u64;
                for &s in &normal_succs[b] {
                    normal_out |= live_in[s];
                }
                let mut exc_out = 0u64;
                for &s in &exc_succs[b] {
                    exc_out |= live_in[s];
                }
                let after_body = last_use[b] | exc_out | (normal_out & !last_def[b]);
                let new_in = body_use[b] | (after_body & !body_def[b]);
                if new_in != live_in[b] {
                    live_in[b] = new_in;
                    for &p in &preds[b] {
                        if !in_wl[p] {
                            in_wl[p] = true;
                            wl.push_back(p);
                        }
                    }
                }
            }

            for (ci, cand) in candidates.iter().enumerate() {
                if cand_is_dead[ci] {
                    continue;
                }
                let Some(bit) = bit_for(cand.reg) else {
                    continue;
                };
                let ft_live = cand.pc + 2 < n && (live_in[pc_to_block[cand.pc + 2]] & bit) != 0;
                let tgt_live = cand
                    .target_pc
                    .is_some_and(|t| (live_in[pc_to_block[t]] & bit) != 0);
                cand_is_dead[ci] = !ft_live && !tgt_live;
            }
        }
    }

    if !cand_is_dead.iter().any(|&d| d) {
        return transformed;
    }

    let mut keep = vec![true; n];
    for (ci, cand) in candidates.into_iter().enumerate() {
        if cand_is_dead[ci] {
            keep[cand.pc] = false;
            transformed[cand.pc + 1] = cand.new_insn;
            // Preserve the originating BinOp's exact source line and PEP 657
            // caret span on the fused CmpJump instruction.
            locs.copy_slot(cand.pc + 1, cand.pc);
        }
    }
    compact_with_locs(transformed, locs, &keep)
}
