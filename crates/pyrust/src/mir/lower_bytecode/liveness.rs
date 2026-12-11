//! Exact backward SSA liveness and RPO linear live-interval computation.

use std::collections::HashSet;

use smallvec::SmallVec;

use crate::bytecode::Insn;

use crate::mir::ir::{BlockId, MirFn, MirInst, MirOp, Terminator, Val};
use crate::mir::verify::DominatorTree;

/// Exact SSA liveness, RPO live intervals, use counts, and local write/barrier
/// positions needed by coalescing and linear-scan register allocation.
pub(super) struct LivenessInfo {
    pub(super) live_in: Vec<HashSet<Val>>,
    pub(super) live_out: Vec<HashSet<Val>>,
    pub(super) start_pos: Vec<usize>,
    pub(super) end_pos: Vec<usize>,
    pub(super) block_start: Vec<usize>,
    pub(super) use_count: Vec<u32>,
    pub(super) local_write_positions: Vec<Vec<usize>>,
    pub(super) barrier_positions: Vec<usize>,
    pub(super) aliased_locals: bool,
    /// Per block `bi`, `(inst_idx, live_vals)` for every `Insn::PopExcept`
    /// that pops an active exception handler whose handler-entry live set is
    /// non-empty. Empty when the function has no `SetupExcept`.
    pub(super) pop_except_live: Vec<Vec<(usize, Vec<Val>)>>,
}

#[inline]
fn is_pop_except(inst: &MirInst) -> bool {
    matches!(
        inst.op,
        MirOp::SideEffectInsn {
            insn: Insn::PopExcept,
            ..
        }
    )
}

/// Active exception-handler coverage for a [`MirFn`], derived from
/// `Terminator::SetupExcept` / `Insn::PopExcept` edges.
///
/// Mirrors the bytecode optimizer's `analyze_active_handler_stacks` pass:
/// every block inside a protected region records the `SetupExcept` block(s)
/// whose handler can be entered abruptly when an instruction or terminator
/// raises (#4034).
struct ActiveHandlers {
    /// Active `SetupExcept` block(s) at the terminator of each block `bi`
    /// (innermost active handler in consistent mode; all possibly-active
    /// handlers in the conservative dynamic-stack fallback).
    at_term: Vec<SmallVec<[BlockId; 2]>>,
    /// Per block `bi`, `(inst_idx, popped_setup_bb)` pairs for every
    /// `Insn::PopExcept` that pops an active handler (consistent mode only;
    /// empty in fallback mode where `at_term` already covers the whole block).
    pop_events: Vec<SmallVec<[(usize, BlockId); 2]>>,
}

/// Compute active `SetupExcept` handlers for every reachable block in `func`.
/// Returns `None` immediately when the function contains no `SetupExcept`.
fn compute_active_handlers(func: &MirFn, dom: &DominatorTree) -> Option<ActiveHandlers> {
    let has_setup = dom.rpo.iter().any(|&bb_id| {
        matches!(
            func.blocks[bb_id.0 as usize].term,
            Terminator::SetupExcept { .. }
        )
    });
    if !has_setup {
        return None;
    }

    let nb = func.blocks.len();
    let mut stack_in: Vec<Option<SmallVec<[BlockId; 4]>>> = vec![None; nb];
    let mut work: Vec<BlockId> = Vec::new();
    let entry_idx = func.entry.0 as usize;
    if entry_idx < nb {
        stack_in[entry_idx] = Some(SmallVec::new());
        work.push(func.entry);
    }

    let propagate = |stack_in: &mut [Option<SmallVec<[BlockId; 4]>>],
                     work: &mut Vec<BlockId>,
                     target: BlockId,
                     stack: &[BlockId]|
     -> bool {
        let ti = target.0 as usize;
        if ti >= stack_in.len() {
            return true;
        }
        match &stack_in[ti] {
            None => {
                stack_in[ti] = Some(SmallVec::from_slice(stack));
                work.push(target);
                true
            }
            Some(existing) => existing.as_slice() == stack,
        }
    };

    let mut consistent = true;
    while let Some(bb_id) = work.pop() {
        let bi = bb_id.0 as usize;
        let mut cur = stack_in[bi]
            .clone()
            .expect("queued block must have an active handler stack");
        for inst in &func.blocks[bi].instrs {
            if is_pop_except(inst) {
                cur.pop();
            }
        }
        let ok = match &func.blocks[bi].term {
            Terminator::SetupExcept {
                try_bb, handler_bb, ..
            } => {
                let mut pushed = cur.clone();
                pushed.push(bb_id);
                propagate(&mut stack_in, &mut work, *try_bb, &pushed)
                    && propagate(&mut stack_in, &mut work, *handler_bb, &cur)
            }
            term => {
                let mut all_ok = true;
                for succ in term.successors() {
                    if !propagate(&mut stack_in, &mut work, succ, &cur) {
                        all_ok = false;
                        break;
                    }
                }
                all_ok
            }
        };
        if !ok {
            consistent = false;
            break;
        }
    }

    let mut at_term: Vec<SmallVec<[BlockId; 2]>> = vec![SmallVec::new(); nb];
    let mut pop_events: Vec<SmallVec<[(usize, BlockId); 2]>> = vec![SmallVec::new(); nb];

    if consistent {
        for &bb_id in &dom.rpo {
            let bi = bb_id.0 as usize;
            let mut cur = stack_in[bi].clone().unwrap_or_default();
            for (ii, inst) in func.blocks[bi].instrs.iter().enumerate() {
                if is_pop_except(inst)
                    && let Some(popped) = cur.pop()
                {
                    pop_events[bi].push((ii, popped));
                }
            }
            if let Some(&top) = cur.last() {
                at_term[bi].push(top);
            }
        }
    } else {
        // Conservative fallback for dynamic-stack bytecode where two paths
        // reach one block with different handler stacks: propagate the union
        // of all `SetupExcept` blocks that may be active at each block.
        let mut possible: Vec<SmallVec<[BlockId; 4]>> = vec![SmallVec::new(); nb];
        let mut fb_work: Vec<BlockId> = Vec::new();
        let mut in_work = vec![false; nb];
        for &bb_id in &dom.rpo {
            let bi = bb_id.0 as usize;
            if let Terminator::SetupExcept { try_bb, .. } = func.blocks[bi].term {
                let ti = try_bb.0 as usize;
                if ti < nb && !possible[ti].contains(&bb_id) {
                    possible[ti].push(bb_id);
                    if !in_work[ti] {
                        in_work[ti] = true;
                        fb_work.push(try_bb);
                    }
                }
            }
        }
        while let Some(bb_id) = fb_work.pop() {
            let bi = bb_id.0 as usize;
            in_work[bi] = false;
            let cur = possible[bi].clone();
            if cur.is_empty() {
                continue;
            }
            for succ in func.blocks[bi].term.successors() {
                let si = succ.0 as usize;
                if si >= nb {
                    continue;
                }
                let mut added = false;
                for &h in &cur {
                    if !possible[si].contains(&h) {
                        possible[si].push(h);
                        added = true;
                    }
                }
                if added && !in_work[si] {
                    in_work[si] = true;
                    fb_work.push(succ);
                }
            }
        }
        for &bb_id in &dom.rpo {
            let bi = bb_id.0 as usize;
            at_term[bi].extend(possible[bi].iter().copied());
        }
    }

    Some(ActiveHandlers {
        at_term,
        pop_events,
    })
}

/// Add all SSA values live on the exception edge of `setup_bb`
/// (`(live_in[handler_bb] \ params[handler_bb]) U handler_args`) to `dst`.
fn add_handler_live(
    func: &MirFn,
    live_in: &[HashSet<Val>],
    setup_bb: BlockId,
    dst: &mut HashSet<Val>,
) {
    if let Terminator::SetupExcept {
        handler_bb,
        handler_args,
        ..
    } = &func.blocks[setup_bb.0 as usize].term
    {
        let hi = handler_bb.0 as usize;
        let handler_params = &func.blocks[hi].params;
        for &v in &live_in[hi] {
            if !handler_params.contains(&v) {
                dst.insert(v);
            }
        }
        for &a in handler_args {
            dst.insert(a);
        }
    }
}

#[inline]
pub(super) fn mir_op_may_invalidate_locals(op: &MirOp) -> bool {
    !matches!(
        op,
        MirOp::Const(_)
            | MirOp::Copy(_)
            | MirOp::LoadLocal(_)
            | MirOp::LoadGlobal { .. }
            | MirOp::LoadCell { .. }
            | MirOp::BuildTuple(_)
            | MirOp::BuildList(_)
    )
}

/// Compute exact backward SSA liveness (`live_in`/`live_out`) and RPO linear
/// `[start_pos, end_pos]` intervals (extended across block boundaries and loop
/// back-edges).
pub(super) fn compute_liveness_and_intervals(func: &MirFn, dom: &DominatorTree) -> LivenessInfo {
    let nvals = func.next_val as usize;
    let nb = func.blocks.len();

    let active_handlers = compute_active_handlers(func, dom);

    // 1. Exact backward SSA liveness per block, including implicit exception
    //    edges from protected instructions/terminators into active
    //    `SetupExcept` handlers (#4034).
    let mut live_in: Vec<HashSet<Val>> = vec![HashSet::new(); nb];
    let mut live_out: Vec<HashSet<Val>> = vec![HashSet::new(); nb];

    for _ in 0..(nb * 4 + 16) {
        let mut changed = false;
        for &bb_id in dom.rpo.iter().rev() {
            let bi = bb_id.0 as usize;
            let block = &func.blocks[bi];

            // Live-out = union over successors of (live_in[succ] \ params[succ])
            // plus all edge args passed from `bi` to `succ`, plus the handler
            // live-in set of any exception handler still active at `block.term`.
            let mut out_set: HashSet<Val> = HashSet::new();
            block.term.for_each_edge(|succ, args| {
                let si = succ.0 as usize;
                let succ_params = &func.blocks[si].params;
                for &v in &live_in[si] {
                    if !succ_params.contains(&v) {
                        out_set.insert(v);
                    }
                }
                for &a in args {
                    out_set.insert(a);
                }
            });
            if let Some(ref ah) = active_handlers {
                for &setup_bb in &ah.at_term[bi] {
                    add_handler_live(func, &live_in, setup_bb, &mut out_set);
                }
            }
            live_out[bi] = out_set.clone();

            // Walk backward through terminator and instructions.
            let mut cur = out_set;
            block.term.for_each_def(|d| {
                cur.remove(&d);
            });
            block.term.for_each_use(|u| {
                cur.insert(u);
            });
            let pop_events = active_handlers
                .as_ref()
                .map(|ah| ah.pop_events[bi].as_slice())
                .unwrap_or(&[]);
            let mut next_pop = pop_events.len();
            for (ii, inst) in block.instrs.iter().enumerate().rev() {
                if next_pop > 0 && pop_events[next_pop - 1].0 == ii {
                    next_pop -= 1;
                    add_handler_live(func, &live_in, pop_events[next_pop].1, &mut cur);
                }
                inst.for_each_def(|d| {
                    cur.remove(&d);
                });
                inst.for_each_use(|u| {
                    cur.insert(u);
                });
            }
            // Block params ARE live-in to `bi` (needed for incoming edge copies).
            for &p in &block.params {
                cur.insert(p);
            }

            if cur != live_in[bi] {
                live_in[bi] = cur;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    // 2. Assign linear positions in RPO order, compute `[start, end]` intervals,
    //    and record every write position to canonical local registers `0..num_locals`.
    let mut start_pos: Vec<usize> = vec![usize::MAX; nvals];
    let mut end_pos: Vec<usize> = vec![0; nvals];
    let mut block_start: Vec<usize> = vec![0; nb];
    let mut block_end: Vec<usize> = vec![0; nb];
    let mut use_count: Vec<u32> = vec![0; nvals];
    let mut local_write_positions: Vec<Vec<usize>> = vec![Vec::new(); func.num_locals as usize];
    let mut barrier_positions: Vec<usize> = Vec::new();
    let aliased_locals = !func.is_function_scope;

    let mut cursor = 0usize;
    for &bb_id in &dom.rpo {
        let bi = bb_id.0 as usize;
        let block = &func.blocks[bi];
        block_start[bi] = cursor;
        for &p in &block.params {
            start_pos[p.0 as usize] = start_pos[p.0 as usize].min(cursor);
            end_pos[p.0 as usize] = end_pos[p.0 as usize].max(cursor);
        }
        cursor += 1;

        for inst in &block.instrs {
            let pos = cursor;
            inst.for_each_use(|u| {
                use_count[u.0 as usize] += 1;
                end_pos[u.0 as usize] = end_pos[u.0 as usize].max(pos);
            });
            inst.for_each_def(|d| {
                start_pos[d.0 as usize] = start_pos[d.0 as usize].min(pos);
                end_pos[d.0 as usize] = end_pos[d.0 as usize].max(pos);
            });
            match &inst.op {
                MirOp::LoadLocal(_) => {}
                MirOp::StoreLocal { reg, .. }
                | MirOp::SideEffectInsn {
                    insn: Insn::DeleteLocal(reg, _, _),
                    ..
                } => {
                    if (*reg as usize) < local_write_positions.len() {
                        local_write_positions[*reg as usize].push(pos);
                    }
                }
                op => {
                    if aliased_locals && mir_op_may_invalidate_locals(op) {
                        barrier_positions.push(pos);
                    }
                }
            }
            cursor += 1;
        }

        let tpos = cursor;
        block.term.for_each_use(|u| {
            use_count[u.0 as usize] += 1;
            end_pos[u.0 as usize] = end_pos[u.0 as usize].max(tpos);
        });
        block.term.for_each_def(|d| {
            start_pos[d.0 as usize] = start_pos[d.0 as usize].min(tpos);
            end_pos[d.0 as usize] = end_pos[d.0 as usize].max(tpos);
        });
        block_end[bi] = tpos;
        cursor += 1;
    }

    // Extend intervals for every value live across block boundaries (handles
    // loops, back-edges, out-of-line exception-covered blocks, and arbitrary
    // merges cleanly), and up to any mid-block `PopExcept` for values live
    // into the popped exception handler.
    let mut pop_except_live: Vec<Vec<(usize, Vec<Val>)>> = if active_handlers.is_some() {
        vec![Vec::new(); nb]
    } else {
        Vec::new()
    };

    for &bb_id in &dom.rpo {
        let bi = bb_id.0 as usize;
        for &v in &live_out[bi] {
            let vi = v.0 as usize;
            if start_pos[vi] != usize::MAX {
                end_pos[vi] = end_pos[vi].max(block_end[bi]);
            }
        }
        for &v in &live_in[bi] {
            let vi = v.0 as usize;
            if start_pos[vi] != usize::MAX {
                start_pos[vi] = start_pos[vi].min(block_start[bi]);
                end_pos[vi] = end_pos[vi].max(block_start[bi]);
            }
        }
        if let Some(ref ah) = active_handlers {
            for &(pop_ii, setup_bb) in &ah.pop_events[bi] {
                let mut hlive = HashSet::new();
                add_handler_live(func, &live_in, setup_bb, &mut hlive);
                if hlive.is_empty() {
                    continue;
                }
                let pop_pos = block_start[bi] + 1 + pop_ii;
                for &v in &hlive {
                    let vi = v.0 as usize;
                    if start_pos[vi] != usize::MAX {
                        start_pos[vi] = start_pos[vi].min(block_start[bi]);
                        end_pos[vi] = end_pos[vi].max(pop_pos);
                    }
                }
                let mut vals: Vec<Val> = hlive.into_iter().collect();
                vals.sort_unstable();
                pop_except_live[bi].push((pop_ii, vals));
            }
        }
    }

    LivenessInfo {
        live_in,
        live_out,
        start_pos,
        end_pos,
        block_start,
        use_count,
        local_write_positions,
        barrier_positions,
        aliased_locals,
        pop_except_live,
    }
}
