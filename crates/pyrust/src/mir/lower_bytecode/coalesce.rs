//! Zero-copy register coalescing heuristics for canonical locals, `ForIter`
//! loop variables, named-local and anonymous temporary phi parameters, and
//! `Call` callee-slot reuse.

use smallvec::SmallVec;

use crate::bytecode::{Insn, Reg};

use crate::mir::ir::{BlockId, MirFn, MirOp, Terminator, Val};
use crate::mir::verify::DominatorTree;

use super::liveness::{LivenessInfo, mir_op_may_invalidate_locals};

/// A coalesced web of non-preassigned temporary SSA values (typically a
/// short-circuit `and`/`or` or conditional-expression merge param and its
/// incoming edge arguments) whose linear live intervals are pairwise strictly
/// disjoint and therefore safely share one temporary register across
/// `[start, end]`.
pub(super) struct TempWeb {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) first_val: Val,
    pub(super) members: SmallVec<[Val; 4]>,
}

/// Pre-assigned register hints computed before linear-scan allocation.
pub(super) struct CoalescePlan {
    pub(super) val_to_reg: Vec<Reg>,
    pub(super) preassigned: Vec<bool>,
    pub(super) call_reused_base: Vec<Option<Val>>,
    /// Merged temporary phi webs (empty when no multi-value web was formed).
    pub(super) temp_webs: Vec<TempWeb>,
    /// Index into `temp_webs` for each SSA [`Val`], or `u32::MAX` for singletons
    /// (empty when `temp_webs` is empty).
    pub(super) temp_web_of: Vec<u32>,
}

#[inline]
fn inst_clobbers_local(op: &MirOp, r: Reg, aliased_locals: bool) -> bool {
    match op {
        MirOp::StoreLocal { reg, .. }
        | MirOp::SideEffectInsn {
            insn: Insn::DeleteLocal(reg, _, _),
            ..
        } => *reg == r,
        other => aliased_locals && mir_op_may_invalidate_locals(other),
    }
}

/// Verify that canonical local `R[r]` is never clobbered before a subsequent
/// use of `v` in `origin_bb` (starting at `origin_start_ii`) or in any other
/// block where `v` is live-in.
fn is_local_unclobbered_while_live(
    func: &MirFn,
    dom: &DominatorTree,
    liveness: &LivenessInfo,
    v: Val,
    r: Reg,
    origin_bb: usize,
    origin_start_ii: usize,
) -> bool {
    for &bb_id in &dom.rpo {
        let bi = bb_id.0 as usize;
        let start_ii = if bi == origin_bb {
            origin_start_ii
        } else if liveness.live_in[bi].contains(&v) {
            0
        } else {
            continue;
        };
        let block = &func.blocks[bi];
        let pop_live = liveness
            .pop_except_live
            .get(bi)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let mut clobbered = false;
        for (offset, inst) in block.instrs[start_ii..].iter().enumerate() {
            let ii = start_ii + offset;
            let mut used_here = false;
            inst.for_each_use(|u| {
                if u == v {
                    used_here = true;
                }
            });
            if clobbered
                && (used_here
                    || pop_live
                        .iter()
                        .any(|(pop_ii, vals)| *pop_ii == ii && vals.binary_search(&v).is_ok()))
            {
                return false;
            }
            if inst_clobbers_local(&inst.op, r, liveness.aliased_locals) {
                clobbered = true;
            }
        }
        if clobbered {
            let mut used_in_term = false;
            block.term.for_each_use(|u| {
                if u == v {
                    used_in_term = true;
                }
            });
            if used_in_term || liveness.live_out[bi].contains(&v) {
                return false;
            }
        }
    }
    true
}

/// Compute pre-assigned canonical register coalescing and `Call` callee-reuse
/// hints before linear-scan allocation.
pub(super) fn compute_coalescing(
    func: &MirFn,
    dom: &DominatorTree,
    liveness: &LivenessInfo,
) -> CoalescePlan {
    let nvals = func.next_val as usize;
    let mut val_to_reg: Vec<Reg> = vec![func.num_locals; nvals];
    let mut preassigned: Vec<bool> = vec![false; nvals];

    // 1. Coalesce `LoadLocal(r)` directly into canonical `R[r]` whenever `R[r]`
    //    cannot be clobbered while the loaded value is live.
    let mut load_local_def_loc: Vec<Option<(usize, usize, Reg)>> = vec![None; nvals];
    for &bb_id in &dom.rpo {
        let bi = bb_id.0 as usize;
        for (ii, inst) in func.blocks[bi].instrs.iter().enumerate() {
            if let (Some(def), MirOp::LoadLocal(r)) = (inst.def, &inst.op) {
                load_local_def_loc[def.0 as usize] = Some((bi, ii, *r));
            }
        }
    }

    for (vi, def_loc) in load_local_def_loc.into_iter().enumerate() {
        let Some((def_bi, def_ii, r)) = def_loc else {
            continue;
        };
        if (r as usize) >= liveness.local_write_positions.len() {
            continue;
        }
        let v = Val(vi as u32);
        let never_written = liveness.local_write_positions[r as usize].is_empty()
            && liveness.barrier_positions.is_empty();
        if never_written
            || is_local_unclobbered_while_live(func, dom, liveness, v, r, def_bi, def_ii + 1)
        {
            val_to_reg[vi] = r;
            preassigned[vi] = true;
        }
    }

    // 2. Coalesce `ForIter::dst` directly into the loop variable when `body_bb`
    //    immediately stores it via `StoreLocal { reg, val: dst }`. A sole use
    //    needs no further proof; when the body also reads `dst` (the common
    //    `for x in xs: ... x ...` shape) `R[reg]` must stay unclobbered while
    //    `dst` is live, exactly as for a coalesced `LoadLocal`. `ForIter` does
    //    not write `dst` on exhaustion, so the loop variable keeps its last
    //    (or still-unbound) value either way.
    for &bb_id in &dom.rpo {
        let bi = bb_id.0 as usize;
        if let Terminator::ForIter { dst, body_bb, .. } = func.blocks[bi].term
            && let Some(first_inst) = func.blocks[body_bb.0 as usize].instrs.first()
            && let MirOp::StoreLocal { reg, val } = first_inst.op
            && val == dst
            && ((liveness.use_count[dst.0 as usize] == 1)
                || ((reg as usize) < liveness.local_write_positions.len()
                    && is_local_unclobbered_while_live(
                        func,
                        dom,
                        liveness,
                        dst,
                        reg,
                        body_bb.0 as usize,
                        1,
                    )))
        {
            val_to_reg[dst.0 as usize] = reg;
            preassigned[dst.0 as usize] = true;
        }
    }

    // 2b. Coalesce the `n` results of an `Unpack` (`for a, b in ...`, `a, b = t`)
    //     directly into consecutive canonical locals when every result is
    //     immediately stored, in order, by `StoreLocal { reg: r + i, val: d_i }`
    //     and each `R[r + i]` stays unclobbered while `d_i` is live. The VM then
    //     writes the targets in place (`store_loop_pair` already targets the
    //     `Unpack` window) and the trailing stores become no-ops.
    for &bb_id in &dom.rpo {
        let bi = bb_id.0 as usize;
        let instrs = &func.blocks[bi].instrs;
        for (ii, inst) in instrs.iter().enumerate() {
            let MirOp::SideEffectInsn {
                insn: Insn::Unpack(_, _, n),
                defs,
                ..
            } = &inst.op
            else {
                continue;
            };
            let n = *n as usize;
            if n < 2 || defs.len() != n {
                continue;
            }
            let Some(stores) = instrs.get(ii + 1..ii + 1 + n) else {
                continue;
            };
            let mut base: Option<Reg> = None;
            let mut ok = true;
            for (k, (store, &d)) in stores.iter().zip(defs.iter()).enumerate() {
                let MirOp::StoreLocal { reg, val } = store.op else {
                    ok = false;
                    break;
                };
                let expected = *base.get_or_insert(reg) + k as Reg;
                if val != d || reg != expected || preassigned[d.0 as usize] {
                    ok = false;
                    break;
                }
            }
            let Some(base) = base.filter(|_| ok) else {
                continue;
            };
            if (base as usize) + n > liveness.local_write_positions.len() {
                continue;
            }
            let proven = defs.iter().enumerate().all(|(k, &d)| {
                liveness.use_count[d.0 as usize] == 1
                    || is_local_unclobbered_while_live(
                        func,
                        dom,
                        liveness,
                        d,
                        base + k as Reg,
                        bi,
                        ii + 2 + k,
                    )
            });
            if proven {
                for (k, &d) in defs.iter().enumerate() {
                    val_to_reg[d.0 as usize] = base + k as Reg;
                    preassigned[d.0 as usize] = true;
                }
            }
        }
    }

    // 3. Coalesce named-local block parameters (and their single-block defining
    //    edge args) directly into canonical `R[r]` when every incoming edge
    //    already writes `StoreLocal { reg: r, val: arg }` and `r` is never
    //    clobbered while the param is live.
    //
    //    An incoming arg counts as stored to `r` when it is a `StoreLocal { reg: r }`
    //    target, or when it is itself a block parameter of the same web that is
    //    coalesced into `r` (chained params: nested loop headers and `if`/`else`
    //    joins pass the outer param straight through). Such webs are cyclic
    //    (`outer <-> inner`), so candidates are chosen optimistically and shrunk
    //    to a fixpoint. An edge arg is then coalesced into `r` as well when it
    //    is single-use-stored, or when its defining op is immediately followed
    //    by `StoreLocal { reg: r }` and `R[r]` stays unclobbered while it is
    //    live (the multi-use loop-carried `i += 1` shape).
    let mut stored_to_local: Vec<Option<Reg>> = vec![None; nvals];
    let mut def_loc: Vec<Option<(usize, usize)>> = vec![None; nvals];
    let mut is_param: Vec<bool> = vec![false; nvals];
    for &bb_id in &dom.rpo {
        let bi = bb_id.0 as usize;
        for &p in &func.blocks[bi].params {
            is_param[p.0 as usize] = true;
        }
        for (ii, inst) in func.blocks[bi].instrs.iter().enumerate() {
            if let MirOp::StoreLocal { reg, val } = inst.op {
                stored_to_local[val.0 as usize] = Some(reg);
            }
            if let Some(d) = inst.def {
                def_loc[d.0 as usize] = Some((bi, ii));
            }
        }
    }

    struct ParamCand {
        param: Val,
        reg: Reg,
        args: SmallVec<[Val; 4]>,
    }
    let mut cands: Vec<ParamCand> = Vec::new();
    for &bb_id in &dom.rpo {
        let bi = bb_id.0 as usize;
        for (pi, &param) in func.blocks[bi].params.iter().enumerate() {
            let mut common_reg: Option<Reg> = None;
            let mut all_match = true;
            let mut edge_args: SmallVec<[Val; 4]> = SmallVec::new();
            for &pred in &func.blocks[bi].preds {
                func.blocks[pred.0 as usize]
                    .term
                    .for_each_edge(|target, args| {
                        if target == bb_id
                            && let Some(&arg) = args.get(pi)
                        {
                            if arg == param {
                                return;
                            }
                            edge_args.push(arg);
                            match (common_reg, stored_to_local[arg.0 as usize]) {
                                (None, Some(r)) => common_reg = Some(r),
                                (Some(prev), Some(r)) if prev == r => {}
                                // A chained param is verified against the
                                // other candidates below.
                                (_, None) if is_param[arg.0 as usize] => {}
                                _ => all_match = false,
                            }
                        }
                    });
            }
            if !all_match {
                continue;
            }
            let Some(r) = common_reg else {
                continue;
            };
            if (r as usize) >= liveness.local_write_positions.len() {
                continue;
            }
            if is_local_unclobbered_while_live(func, dom, liveness, param, r, bi, 0) {
                cands.push(ParamCand {
                    param,
                    reg: r,
                    args: edge_args,
                });
            }
        }
    }

    // Shrink to a fixpoint: a chained-param arg must itself be a surviving
    // candidate for the same register (otherwise the edge copy into `R[r]`
    // would write a value that is not the current value of local `r`).
    let mut cand_reg: Vec<Option<Reg>> = vec![None; nvals];
    for c in &cands {
        cand_reg[c.param.0 as usize] = Some(c.reg);
    }
    loop {
        let mut changed = false;
        cands.retain(|c| {
            let ok = c.args.iter().all(|a| {
                stored_to_local[a.0 as usize] == Some(c.reg)
                    || (is_param[a.0 as usize] && cand_reg[a.0 as usize] == Some(c.reg))
            });
            if !ok {
                cand_reg[c.param.0 as usize] = None;
                changed = true;
            }
            ok
        });
        if !changed {
            break;
        }
    }

    for c in &cands {
        val_to_reg[c.param.0 as usize] = c.reg;
        preassigned[c.param.0 as usize] = true;
    }
    for c in &cands {
        let r = c.reg;
        for &arg in &c.args {
            let ai = arg.0 as usize;
            if preassigned[ai] || is_param[ai] {
                continue;
            }
            let single_use = liveness.use_count[ai] == 2;
            let stored_in_place = || {
                let Some((bi, ii)) = def_loc[ai] else {
                    return false;
                };
                let instrs = &func.blocks[bi].instrs;
                matches!(
                    instrs.get(ii + 1).map(|n| &n.op),
                    Some(MirOp::StoreLocal { reg, val }) if *reg == r && *val == arg
                ) && can_coalesce_op_into_reg(&instrs[ii].op)
                    && is_local_unclobbered_while_live(func, dom, liveness, arg, r, bi, ii + 2)
            };
            if single_use || stored_in_place() {
                val_to_reg[ai] = r;
                preassigned[ai] = true;
            }
        }
    }

    // 3b. Coalesce `StoreLocal`-headed merge parameters (such as `x = a if c else b`
    //     or nested ternaries) directly into canonical `R[r]` when:
    //     - `bb.instrs.first()` is `StoreLocal { reg: r, val: param }`,
    //     - `R[r]` stays unclobbered while `param` is live (or `param` has a sole use),
    //     - no other value in `live_in[bb]` is preassigned to `r`, and
    //     - every reachable incoming edge is an unconditional `Terminator::Jump`
    //       (or already carries a value preassigned to `r`), so preassigning
    //       `param` never introduces a forward critical-edge trampoline.
    //     Chained empty-`Jump` merge params inherit `r`, and a `Jump`-final
    //     single-use edge arg whose op can write directly into `r` coalesces
    //     into `r` as well when no other value live-out of `pred` occupies `r`.
    let mut store_param_reg: Vec<Option<Reg>> = vec![None; nvals];
    let has_only_jump_or_matching_edges =
        |bb_id: BlockId, pi: usize, param: Val, r: Reg, pre: &[bool], v2r: &[Reg]| {
            let mut ok = true;
            for &pred in &func.blocks[bb_id.0 as usize].preds {
                let pred_bi = pred.0 as usize;
                if dom.rpo_index[pred_bi] == usize::MAX {
                    continue;
                }
                let is_jump = matches!(func.blocks[pred_bi].term, Terminator::Jump { .. });
                func.blocks[pred_bi].term.for_each_edge(|target, args| {
                    if target == bb_id
                        && let Some(&arg) = args.get(pi)
                        && arg != param
                        && !is_jump
                        && !(pre[arg.0 as usize] && v2r[arg.0 as usize] == r)
                    {
                        ok = false;
                    }
                });
                if !ok {
                    return false;
                }
            }
            true
        };

    for &bb_id in &dom.rpo {
        let bi = bb_id.0 as usize;
        let block = &func.blocks[bi];
        let Some(first_inst) = block.instrs.first() else {
            continue;
        };
        let MirOp::StoreLocal { reg: r, val } = first_inst.op else {
            continue;
        };
        if (r as usize) >= liveness.local_write_positions.len()
            || preassigned[val.0 as usize]
            || !is_param[val.0 as usize]
        {
            continue;
        }
        let Some(pi) = block.params.iter().position(|&p| p == val) else {
            continue;
        };
        let unclobbered = liveness.use_count[val.0 as usize] == 1
            || is_local_unclobbered_while_live(func, dom, liveness, val, r, bi, 1);
        if !unclobbered {
            continue;
        }
        if liveness.live_in[bi]
            .iter()
            .any(|&v| v != val && preassigned[v.0 as usize] && val_to_reg[v.0 as usize] == r)
        {
            continue;
        }
        if has_only_jump_or_matching_edges(bb_id, pi, val, r, &preassigned, &val_to_reg) {
            val_to_reg[val.0 as usize] = r;
            preassigned[val.0 as usize] = true;
            store_param_reg[val.0 as usize] = Some(r);
        }
    }

    // Propagate `StoreLocal`-headed params backward through empty `Jump` merge
    // blocks (e.g. nested ternary expressions).
    loop {
        let mut changed = false;
        for &bb_id in &dom.rpo {
            let bi = bb_id.0 as usize;
            let block = &func.blocks[bi];
            if !block.instrs.is_empty() {
                continue;
            }
            let Terminator::Jump { target, args } = &block.term else {
                continue;
            };
            let ti = target.0 as usize;
            if dom.rpo_index[ti] == usize::MAX {
                continue;
            }
            for (pi, &param) in block.params.iter().enumerate() {
                let vi = param.0 as usize;
                if preassigned[vi] || liveness.use_count[vi] != 1 {
                    continue;
                }
                let Some(t_pi) = args.iter().position(|&a| a == param) else {
                    continue;
                };
                let Some(&target_param) = func.blocks[ti].params.get(t_pi) else {
                    continue;
                };
                let Some(r) = store_param_reg[target_param.0 as usize] else {
                    continue;
                };
                let live_conflict = liveness.live_in[bi]
                    .iter()
                    .chain(liveness.live_out[bi].iter())
                    .any(|&v| {
                        v != param && preassigned[v.0 as usize] && val_to_reg[v.0 as usize] == r
                    });
                if live_conflict {
                    continue;
                }
                if has_only_jump_or_matching_edges(bb_id, pi, param, r, &preassigned, &val_to_reg) {
                    val_to_reg[vi] = r;
                    preassigned[vi] = true;
                    store_param_reg[vi] = Some(r);
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }

    // Coalesce `Jump`-final single-use edge args directly into their
    // `StoreLocal`-headed target param's canonical local register.
    for &pred_id in &dom.rpo {
        let pred_bi = pred_id.0 as usize;
        let pred_block = &func.blocks[pred_bi];
        let Terminator::Jump { target, args } = &pred_block.term else {
            continue;
        };
        let ti = target.0 as usize;
        if dom.rpo_index[ti] == usize::MAX {
            continue;
        }
        let Some(last_inst) = pred_block.instrs.last() else {
            continue;
        };
        let Some(def) = last_inst.def else {
            continue;
        };
        let di = def.0 as usize;
        if preassigned[di]
            || liveness.use_count[di] != 1
            || !can_coalesce_op_into_reg(&last_inst.op)
        {
            continue;
        }
        let Some(pi) = args.iter().position(|&a| a == def) else {
            continue;
        };
        let Some(&target_param) = func.blocks[ti].params.get(pi) else {
            continue;
        };
        let Some(r) = store_param_reg[target_param.0 as usize] else {
            continue;
        };
        if liveness.live_out[pred_bi]
            .iter()
            .any(|&v| v != def && preassigned[v.0 as usize] && val_to_reg[v.0 as usize] == r)
        {
            continue;
        }
        val_to_reg[di] = r;
        preassigned[di] = true;
    }

    // 3c. The step-3 in-place rule for values that are not phi edge args: a
    //     multi-use value whose defining op is immediately followed by
    //     `StoreLocal { reg: r, val }` is written straight into `R[r]` when
    //     `R[r]` stays unclobbered while it is live.  This is the shape of a
    //     local without a loop phi (e.g. a parameter) updated in a rotated
    //     `while` loop whose bottom test re-reads it (#3730); without it the
    //     update lands in a temp and needs a `Move` into `R[r]`.  No other
    //     value placed in `R[r]` may be live across the definition (its last
    //     use may be the defining op itself, which reads before it writes).
    let mut local_reg_vals: Vec<SmallVec<[usize; 4]>> =
        vec![SmallVec::new(); liveness.local_write_positions.len()];
    for (vi, &placed) in preassigned.iter().enumerate() {
        if let Some(vals) = placed
            .then(|| local_reg_vals.get_mut(val_to_reg[vi] as usize))
            .flatten()
        {
            vals.push(vi);
        }
    }
    for &bb_id in &dom.rpo {
        let bi = bb_id.0 as usize;
        let instrs = &func.blocks[bi].instrs;
        for (ii, pair) in instrs.windows(2).enumerate() {
            let Some(def) = pair[0].def else {
                continue;
            };
            let di = def.0 as usize;
            let MirOp::StoreLocal { reg: r, val } = pair[1].op else {
                continue;
            };
            if val != def
                || preassigned[di]
                || is_param[di]
                || liveness.use_count[di] < 2
                || (r as usize) >= local_reg_vals.len()
                || !can_coalesce_op_into_reg(&pair[0].op)
                || !is_local_unclobbered_while_live(func, dom, liveness, def, r, bi, ii + 2)
            {
                continue;
            }
            let def_pos = liveness.block_start[bi] + 1 + ii;
            let live_across_def = local_reg_vals[r as usize].iter().any(|&vi| {
                liveness.start_pos[vi] != usize::MAX
                    && liveness.start_pos[vi] < def_pos
                    && liveness.end_pos[vi] > def_pos
            });
            if live_across_def {
                continue;
            }
            val_to_reg[di] = r;
            preassigned[di] = true;
            local_reg_vals[r as usize].push(di);
        }
    }

    // 4. Record a result-reuse preference when the callee (`Call`) or the
    //    receiver (`CallMethod` / `CallMethodKw`, read before the result is
    //    written) dies right at the call. Writing the result over that dead
    //    temp also releases it as the call returns, like CPython popping its
    //    stack, so e.g. `open(p, "w", encoding=e).write(s)` flushes the file
    //    at the end of the statement (#3318).
    let mut call_reused_base: Vec<Option<Val>> = vec![None; nvals];
    for &bb_id in &dom.rpo {
        let bi = bb_id.0 as usize;
        let block = &func.blocks[bi];
        for (ii, inst) in block.instrs.iter().enumerate() {
            let Some(def) = inst.def else {
                continue;
            };
            let reused = match &inst.op {
                MirOp::Call { callee, .. } => *callee,
                MirOp::SideEffectInsn {
                    insn: Insn::CallMethod { .. } | Insn::CallMethodKw(_) | Insn::CallSuperMethod(_),
                    uses,
                    defs,
                } if defs.len() == 1 => match uses.first() {
                    Some(&receiver) => receiver,
                    None => continue,
                },
                _ => continue,
            };
            let pos = liveness.block_start[bi] + 1 + ii;
            if liveness.end_pos[reused.0 as usize] <= pos && !preassigned[reused.0 as usize] {
                call_reused_base[def.0 as usize] = Some(reused);
            }
        }
    }

    // 5. Coalesce anonymous temporary block parameters (e.g. short-circuit
    //    `and`/`or` merge phis inside `while j >= 0 and arr[j] > key:` and
    //    non-stored conditional expressions) with their non-preassigned incoming
    //    edge arguments into shared temporary phi webs (#3720).
    //
    //    Two webs merge only when every pair of members has strictly disjoint
    //    RPO linear live intervals (`end_pos[u] < start_pos[v]` or vice versa),
    //    which guarantees zero register interference across all reachable CFG
    //    paths (including exception regions) and matches linear scan's own
    //    register-reuse invariant. We also preserve `#3318` call-receiver reuse
    //    by never merging a `call_reused_base` result unless it remains the
    //    earliest-starting value in its web.
    let (temp_webs, temp_web_of) =
        compute_temp_phi_webs(func, dom, liveness, &preassigned, &call_reused_base);

    CoalescePlan {
        val_to_reg,
        preassigned,
        call_reused_base,
        temp_webs,
        temp_web_of,
    }
}

/// Group non-preassigned temporary phi parameters and their incoming edge args
/// into interference-free [`TempWeb`]s via union-find with strict pairwise
/// linear-interval disjointness.
fn compute_temp_phi_webs(
    func: &MirFn,
    dom: &DominatorTree,
    liveness: &LivenessInfo,
    preassigned: &[bool],
    call_reused_base: &[Option<Val>],
) -> (Vec<TempWeb>, Vec<u32>) {
    let mut phi_edges: Vec<(Val, Val)> = Vec::new();
    for &pred_id in &dom.rpo {
        func.blocks[pred_id.0 as usize]
            .term
            .for_each_edge(|target, args| {
                let ti = target.0 as usize;
                if dom.rpo_index[ti] == usize::MAX {
                    return;
                }
                for (&param, &arg) in func.blocks[ti].params.iter().zip(args.iter()) {
                    let pi = param.0 as usize;
                    let ai = arg.0 as usize;
                    if param != arg
                        && !preassigned[pi]
                        && !preassigned[ai]
                        && liveness.start_pos[pi] != usize::MAX
                        && liveness.start_pos[ai] != usize::MAX
                    {
                        phi_edges.push((param, arg));
                    }
                }
            });
    }
    if phi_edges.is_empty() {
        return (Vec::new(), Vec::new());
    }

    let nvals = func.next_val as usize;
    let mut parent: Vec<usize> = (0..nvals).collect();
    let mut members: Vec<SmallVec<[Val; 4]>> = vec![SmallVec::new(); nvals];
    let mut web_start: Vec<usize> = liveness.start_pos.clone();
    let mut web_end: Vec<usize> = liveness.end_pos.clone();

    for &(p, a) in &phi_edges {
        for v in [p, a] {
            let vi = v.0 as usize;
            if members[vi].is_empty() {
                members[vi].push(v);
            }
        }
    }

    fn find(parent: &mut [usize], mut x: usize) -> usize {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }
        x
    }

    let mut any_merged = false;
    for (param, arg) in phi_edges {
        let rp = find(&mut parent, param.0 as usize);
        let ra = find(&mut parent, arg.0 as usize);
        if rp == ra {
            continue;
        }
        let disjoint = members[rp].iter().all(|&u| {
            let us = liveness.start_pos[u.0 as usize];
            let ue = liveness.end_pos[u.0 as usize];
            members[ra].iter().all(|&v| {
                let vs = liveness.start_pos[v.0 as usize];
                let ve = liveness.end_pos[v.0 as usize];
                ue < vs || ve < us
            })
        });
        if !disjoint {
            continue;
        }
        let merged_start = web_start[rp].min(web_start[ra]);
        let preserves_call_reuse = members[rp].iter().chain(members[ra].iter()).all(|&v| {
            let vi = v.0 as usize;
            call_reused_base[vi].is_none() || liveness.start_pos[vi] == merged_start
        });
        if !preserves_call_reuse {
            continue;
        }
        let merged_end = web_end[rp].max(web_end[ra]);
        let (keep, drop) = if members[rp].len() >= members[ra].len() {
            (rp, ra)
        } else {
            (ra, rp)
        };
        let moved = std::mem::take(&mut members[drop]);
        members[keep].extend(moved);
        parent[drop] = keep;
        web_start[keep] = merged_start;
        web_end[keep] = merged_end;
        any_merged = true;
    }

    if !any_merged {
        return (Vec::new(), Vec::new());
    }

    let mut temp_webs: Vec<TempWeb> = Vec::new();
    let mut temp_web_of: Vec<u32> = vec![u32::MAX; nvals];
    for (root, group) in members.into_iter().enumerate() {
        if group.len() < 2 {
            continue;
        }
        let start = web_start[root];
        let end = web_end[root];
        let first_val = *group
            .iter()
            .min_by_key(|&&v| (liveness.start_pos[v.0 as usize], v.0))
            .expect("non-empty temp web");
        let wi = temp_webs.len() as u32;
        for &v in &group {
            temp_web_of[v.0 as usize] = wi;
        }
        temp_webs.push(TempWeb {
            start,
            end,
            first_val,
            members: group,
        });
    }

    (temp_webs, temp_web_of)
}

/// True when `op` can write directly into a target canonical local register
/// (eliminating a trailing single-use `StoreLocal`).
pub(super) fn can_coalesce_op_into_reg(op: &MirOp) -> bool {
    match op {
        MirOp::Const(_)
        | MirOp::Copy(_)
        | MirOp::BinOp { .. }
        | MirOp::UnaryOp { .. }
        | MirOp::LoadLocal(_)
        | MirOp::LoadGlobal { .. }
        | MirOp::LoadCell { .. }
        | MirOp::GetAttr { .. }
        | MirOp::GetItem { .. }
        | MirOp::Call { .. }
        | MirOp::BuildTuple(_)
        | MirOp::BuildList(_) => true,
        MirOp::SideEffectInsn { defs, .. } => defs.len() == 1,
        _ => false,
    }
}
