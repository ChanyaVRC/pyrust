// ─── Loop-Invariant Code Motion (LICM) ────────────────────────────────────────

use std::collections::{HashMap, HashSet};

use crate::bytecode::{Insn, InsnDesc};
use crate::optimizer::control_flow::{
    BytecodeCtx, SourceLocs, insn_jump_off, rewrite_offsets_with,
};
use crate::optimizer::effects::{insn_ends_basic_block, is_terminator};
use crate::optimizer::register_analysis::{for_each_write, insn_reads_reg, temp_reg_live_from_cfg};

/// Hoist loop-invariant pure instructions out of loop bodies to just before the
/// loop header.
///
/// ## What is hoisted
///
/// Only instructions that are definitely free of observable side effects and
/// write to a temporary register (`dst >= num_locals`):
/// - `LoadConst(dst, idx)` (including `True`/`False`, which compile to
///   `LoadConst`) — loop-invariant when `dst` is a temp.
/// - `LoadNone(dst)` — pure input-free `None` materialization (e.g. omitted
///   slice bounds like `b[1:5]` inside a loop).
///   Named locals (`dst < num_locals`) must not be hoisted: a zero-trip loop
///   must not assign them.
///
/// ## What is NOT hoisted
///
/// Arithmetic, protocol dispatch, calls, attribute/item operations, namespace
/// operations, and all loop/branch/exception instructions are left in place
/// because they may be observable or depend on the iteration context.
///
/// ## Loop detection
///
/// A back edge is any `Jump(k)` whose target is at or before the current
/// instruction.  Multiple back edges may target the same header: an early one
/// can be a `continue`, while the last one is the loop latch.  Those edges are
/// combined into one complete `[header_pc, last_latch_pc]` interval so LICM
/// always computes the write set over the whole compiler-shaped loop body.
/// Nested loops are handled individually: the inner loop's interval is hoisted
/// just before its own header, not before the outer header.
///
/// ## Exception handlers
///
/// If `SetupExcept` or `PopExcept` appears anywhere inside `[header, latch]` the
/// entire loop is skipped — hoisting across exception regions is not safe.
///
/// ## Fixed-point iteration
///
/// The pass repeats the hoist loop until no new instructions are moved, so that
/// an instruction whose invariant inputs were themselves just hoisted can also be
/// hoisted in the same call.
pub(in crate::optimizer) fn collect_complete_loop_intervals(insns: &[Insn]) -> Vec<(usize, usize)> {
    let mut intervals: Vec<(usize, usize)> = Vec::new();
    let mut interval_index_by_header: HashMap<usize, usize> = HashMap::new();

    for (i, insn) in insns.iter().enumerate() {
        if let Insn::Jump(k) = insn {
            let target = (i as i64 + 1 + *k as i64) as usize;
            if target <= i {
                if let Some(&interval_index) = interval_index_by_header.get(&target) {
                    intervals[interval_index].1 = i;
                } else {
                    interval_index_by_header.insert(target, intervals.len());
                    intervals.push((target, i));
                }
            }
        }
    }

    intervals
}

pub(in crate::optimizer) fn pass_licm(
    insns: Vec<Insn>,
    locs: &mut SourceLocs,
    descs: &[InsnDesc],
    num_locals: u32,
    ctx: &mut BytecodeCtx,
) -> Vec<Insn> {
    let n = insns.len();
    if n == 0 || !ctx.has_uncond_back_edge(&insns) {
        return insns;
    }

    // Collect each loop's complete interval as (header_pc, last_latch_pc).
    // A Jump(k) at position i is a back edge when the target (i+1+k) <= i.
    //
    // `continue` is also a backward Jump to the loop header, but its source can
    // occur in the middle of the body.  Treating that source as the loop latch
    // truncates the write set and can make a reused temporary look like it has
    // only one writer.  Keep only the last back edge for each header so the
    // interval covers the whole compiler-shaped loop body.
    let mut back_edges = collect_complete_loop_intervals(&insns);

    if back_edges.is_empty() {
        return insns;
    }

    // Process nested loops from the smallest interval outward.  This preserves
    // the existing fixed-point behaviour where an inner invariant may first
    // move to the outer body and then out of the outer loop.
    back_edges.sort_unstable_by_key(|(header, latch)| latch - header);

    // Work on a mutable copy; `hoist` marks which positions to move out.
    let mut insns = insns;

    let mut write_count: HashMap<u32, usize> = HashMap::new();
    let mut written_scratch: Vec<u32> = Vec::new();
    let mut to_hoist: Vec<usize> = Vec::new();

    for (header, latch) in &back_edges {
        let (header, latch) = (*header, *latch);

        // Skip loops that contain exception handling — hoisting across
        // SetupExcept/PopExcept is not safe.
        let has_except = insns[header..=latch]
            .iter()
            .any(|i| matches!(i, Insn::SetupExcept(_) | Insn::PopExcept));
        if has_except {
            continue;
        }

        // Compute the safe hoist boundary of `[body_start..=latch]` first so we
        // can bail before scanning the whole function for external interior
        // entries or allocating `write_count` when no temp `LoadConst` sits in
        // the straight-line prefix.
        let compute_hoist_bound = |insns: &[Insn], body_start: usize| -> usize {
            if matches!(insns[body_start], Insn::Jump(_)) || is_terminator(&insns[body_start]) {
                body_start
            } else {
                let mut bound = body_start + 1;
                for (offset, insn) in insns[(body_start + 1)..=latch].iter().enumerate() {
                    let pc = body_start + 1 + offset;
                    if insn_ends_basic_block(insn)
                        || matches!(insn, Insn::Yield { .. } | Insn::YieldFrom { .. })
                    {
                        bound = pc;
                        break;
                    }
                    bound = pc + 1;
                }
                bound
            }
        };

        let first_hoist_bound = compute_hoist_bound(&insns, header);
        let has_candidate_load = insns[header..first_hoist_bound]
            .iter()
            .any(|i| is_hoistable_temp_load(i, num_locals));
        if !has_candidate_load {
            continue;
        }

        // Skip irreducible loops where an external jump enters strictly inside
        // the loop body (bypassing the pre-header).
        let has_external_interior_entry = insns.iter().enumerate().any(|(idx, insn)| {
            if idx >= header && idx <= latch {
                return false;
            }
            insn_jump_off(insn).is_some_and(|off| {
                let target = idx as i64 + 1 + i64::from(off);
                target > header as i64 && target <= latch as i64
            })
        });
        if has_external_interior_entry {
            continue;
        }

        // `body_start` tracks the current start of the loop body.  Because
        // `is_loop_invariant` only hoists input-free `LoadConst`s, a second
        // round can discover new candidates ONLY when `body_start` itself was
        // hoisted (promoting the next instruction — e.g. `CmpJumpIfFalse` — to
        // become the new loop header and extending `hoist_bound` across the
        // post-header block).  Otherwise we break immediately without a dead
        // rescan round.
        let mut body_start = header;
        let mut hoist_bound = first_hoist_bound;

        loop {
            // Rebuild the write count map for the current loop body [body_start..=latch]
            // reusing scratch buffers instead of allocating a HashSet per instruction.
            write_count.clear();
            for insn in &insns[body_start..=latch] {
                written_scratch.clear();
                for_each_write(insn, descs, |r| {
                    if !written_scratch.contains(&r) {
                        written_scratch.push(r);
                        *write_count.entry(r).or_insert(0) += 1;
                    }
                });
            }
            let handler_stacks = ctx.handler_stacks_if_except(&insns);

            // Collect indices (in order) of instructions to hoist.
            // Only consider instructions strictly within [body_start .. hoist_bound).
            to_hoist.clear();
            for pc in body_start..hoist_bound {
                if is_loop_invariant(
                    &insns,
                    descs,
                    handler_stacks,
                    body_start,
                    pc,
                    &write_count,
                    num_locals,
                ) {
                    to_hoist.push(pc);
                }
            }

            if to_hoist.is_empty() {
                break;
            }

            let hoisted_header = to_hoist[0] == body_start;

            // Strategy: reorder instructions so that the hoisted ones appear at
            // [body_start .. body_start+num_hoisted) — i.e. they slide to the
            // very beginning of the current body — and the remaining body follows
            // at [body_start+num_hoisted .. latch+1).  Instructions before
            // `body_start` and after `latch` are untouched (offsets still rewritten).
            let num_hoisted = to_hoist.len();
            let hoist_set: HashSet<usize> = to_hoist.iter().copied().collect();

            // Build old→new index map (size n+1 for the past-the-end sentinel).
            //
            // `placement_map` says where each old instruction physically lands —
            // hoisted ones move to the pre-header region, non-hoisted body
            // instructions slide down by `num_hoisted`.
            //
            // `jump_target_map` is what `rewrite_offsets` consults when fixing
            // jump targets.  It differs from `placement_map` only for hoisted
            // positions: a jump that originally pointed *at* a hoisted
            // instruction (because that instruction was the first body
            // statement, and the compiler emitted the body-entry jump to its
            // address) must be redirected to the new body entry — i.e. the
            // first non-hoisted instruction at-or-after the old target — not
            // to the hoisted instruction's pre-header slot.  Without this
            // distinction a `CmpJumpIfFalse(_, _, _, k)` whose body started
            // with a hoistable LoadConst would, after LICM, loop back forever
            // into the pre-header.  See issue #323.
            let mut placement_map = vec![0usize; n + 1];
            let mut jump_target_map = vec![0usize; n + 1];

            // Before-body region: indices unchanged.
            for i in 0..body_start {
                placement_map[i] = i;
                jump_target_map[i] = i;
            }
            // Non-hoisted body slots first, so we know where the body now
            // starts and where jumps targeting hoisted instructions should
            // redirect.
            {
                let mut slot = body_start + num_hoisted;
                for pc in body_start..=latch {
                    if !hoist_set.contains(&pc) {
                        placement_map[pc] = slot;
                        jump_target_map[pc] = slot;
                        slot += 1;
                    }
                }
            }
            // Hoisted instructions land at [body_start .. body_start+num_hoisted).
            // Their jump-target redirection is to the first non-hoisted body
            // instruction at-or-after the old position.
            //
            // Compute the redirection for each hoisted pc by scanning forward
            // from pc to the first non-hoisted instruction in the body.  If
            // none exists (everything from pc to latch was hoisted, which is
            // unreachable since the back-edge Jump at latch isn't hoistable),
            // fall back to the slot just past the loop.
            for (i, &pc) in to_hoist.iter().enumerate() {
                placement_map[pc] = body_start + i;
                let redirect = ((pc + 1)..=latch)
                    .find(|p| !hoist_set.contains(p))
                    .map(|p| jump_target_map[p])
                    .unwrap_or(latch + 1);
                jump_target_map[pc] = redirect;
            }
            // After-latch region: indices unchanged.
            for i in (latch + 1)..n {
                placement_map[i] = i;
                jump_target_map[i] = i;
            }
            // Past-the-end sentinel.
            placement_map[n] = n;
            jump_target_map[n] = n;

            // External jumps entering the loop at `body_start` must land on
            // the hoisted pre-header (`body_start`), while back-edges /
            // continues from inside `[body_start..=latch]` jump past the
            // pre-header via `jump_target_map`.
            let mut entry_jump_target_map = jump_target_map.clone();
            entry_jump_target_map[body_start] = body_start;

            // Scatter instructions into their new positions and fix jump offsets.
            let header_line = locs.line_at(body_start);
            let mut new_locs = locs.scatter_permuted(&placement_map[..n]);
            // Hoisted pure `LoadConst`/`LoadNone`s sit immediately before the
            // loop header and execute on loop entry (including zero-trip
            // loops). Assign them the header's line and no caret so
            // `sys.settrace` never fires an interior body line before entering
            // the loop.
            for &pc in &to_hoist {
                let new_i = placement_map[pc];
                new_locs.set_line(new_i, header_line);
                new_locs.clear_col(new_i);
            }
            *locs = new_locs;

            let mut new_insns: Vec<Insn> = vec![Insn::ReturnNone; n];
            for (old_i, insn) in insns.into_iter().enumerate() {
                let new_i = placement_map[old_i];
                let target_map = if old_i >= body_start && old_i <= latch {
                    &jump_target_map
                } else {
                    &entry_jump_target_map
                };
                new_insns[new_i] = rewrite_offsets_with(insn, old_i, &placement_map, target_map);
            }
            insns = new_insns;
            ctx.invalidate_cfg();

            // Advance body_start past the just-hoisted instructions: they now live
            // at [old_body_start .. old_body_start+num_hoisted) and are no longer
            // part of the loop body.
            body_start += num_hoisted;

            // Only re-scan when the old header itself was hoisted, opening a
            // new post-header straight-line prefix.
            if !hoisted_header || body_start > latch {
                break;
            }
            hoist_bound = compute_hoist_bound(&insns, body_start);
            let has_more = insns[body_start..hoist_bound]
                .iter()
                .any(|i| is_hoistable_temp_load(i, num_locals));
            if !has_more {
                break;
            }
        }
    }

    insns
}

/// Returns `true` when `insn` is a pure input-free load (`LoadConst` or
/// `LoadNone`) targeting a temporary register (`>= num_locals`).
#[inline]
fn is_hoistable_temp_load(insn: &Insn, num_locals: u32) -> bool {
    matches!(
        insn,
        Insn::LoadConst(dst, _) | Insn::LoadNone(dst) if *dst >= num_locals
    )
}

/// Returns `true` if `insn` is a pure, loop-invariant instruction.
///
/// An instruction is loop-invariant when:
/// 1. It is a `LoadConst` (including booleans) or `LoadNone`.
/// 2. Its *destination* register is a temporary (`>= num_locals`).  Named
///    locals (index `< num_locals`) are visible outside the loop; hoisting a
///    write to a named local would make the assignment unconditional, which is
///    wrong for zero-trip loops.
/// 3. Its *destination* register is written only by this instruction inside the
///    loop body (`write_count[dst] == 1`).  If another instruction in the body
///    also writes `dst`, hoisting would change the value seen by instructions
///    that execute between the hoist point and the in-body write — incorrect.
///
/// 4. Its *destination* register is not read in `[body_start..pc]` before its
///    definition and is not live at loop entry (`body_start`), so hoisting
///    cannot clobber a loop-carried value or a value read after a zero-trip
///    exit or exception.
///
/// Arithmetic is deliberately excluded even when one operand is constant.
/// Without an exact built-in-type proof, `BinOpConst` / `BinOpImm` can dispatch
/// a user dunder, raise, inspect the live frame, or mutate a shared namespace.
/// Hoisting it would change both the number and timing of those observations,
/// including executing the operation once for a zero-trip loop.
fn is_loop_invariant(
    insns: &[Insn],
    descs: &[InsnDesc],
    handler_stacks: Option<&[Option<Vec<usize>>]>,
    body_start: usize,
    pc: usize,
    write_count: &HashMap<u32, usize>,
    num_locals: u32,
) -> bool {
    // True when `dst` is a temporary register (not a named local).
    let is_temp = |dst: u32| dst >= num_locals;
    // True when `dst` is the sole writer of that register inside the body.
    let sole_writer = |dst: u32| write_count.get(&dst).copied().unwrap_or(0) == 1;

    match &insns[pc] {
        // LoadConst and LoadNone have no register source; safe to hoist only
        // when dst is a temporary, written once in the body, unread before
        // `pc`, and dead at loop entry.  Named locals must not be hoisted: a
        // zero-trip loop must not assign them.
        Insn::LoadConst(dst, _) | Insn::LoadNone(dst) => {
            is_temp(*dst)
                && sole_writer(*dst)
                && !insns[body_start..pc]
                    .iter()
                    .any(|i| insn_reads_reg(i, descs, *dst))
                && !temp_reg_live_from_cfg(insns, descs, None, handler_stacks, body_start, *dst)
        }
        // Everything else: not hoisted.
        _ => false,
    }
}
