// ─── Cross-jumping (tail merging) ─────────────────────────────────────────────

use crate::bytecode::Insn;
use crate::optimizer::effects::is_terminator;

use super::compaction::{SourceLocs, compact_with_locs};
use super::ctx::BytecodeCtx;
use super::insn_jump_off;

/// Tail-merge identical block suffixes: when two or more basic blocks end in
/// an identical sequence of ≥ 2 instructions, replace the duplicate copy with
/// an unconditional `Jump` to the surviving copy.  Runs to a fixed point so
/// that N-arm `if/elif/else` chains have all duplicate tails merged in a single
/// `optimize_fn_code` call.
///
/// ## Algorithm
///
/// 1. Collect all **jump-target** instruction indices (anything pointed to by a
///    `Jump`, `JumpIfTrue/False`, `ForIter`, etc.).
/// 2. Scan every pair of **block terminator** positions `(t_keep, t_dup)` where
///    `t_keep < t_dup`.  A terminator is a `Return`, `ReturnNone`, `Jump`, or
///    `Raise*` instruction.
/// 3. Compare instructions backward from each terminator simultaneously, stopping
///    when they first differ.  Count the number of matching instructions `n`.
/// 4. A merge fires when **all** of the following hold:
///    - `n >= MIN_TAIL` (= 2).
///    - None of the `n` instructions in the duplicate tail contains a jump
///      offset field (`Jump`, `JumpIfFalse`, `ForIter`, `SetupExcept`, etc.) —
///      such offsets encode PC-relative targets that would mismatch between the
///      two locations.
///    - None of the duplicate-side tail instruction indices are jump targets
///      (another instruction jumps *into* the middle of the tail we are about to
///      remove — forbidden).
///    - Every pair of corresponding tail instructions has the same active
///      exception-handler stack.  A shared PC can only have one zero-cost
///      handler-table entry.
///    - Every pair carries the same effective source line and PEP 657 caret
///      span, so traceback attribution is unchanged.
/// 5. When a merge fires: keep `[t_keep - n + 1 .. t_keep]` as-is (survivor);
///    mark `[t_dup - n + 1 .. t_dup - 1]` as removed in `keep[]`; replace
///    `insns[t_dup]` (the duplicate terminator) with `Jump(k)` pointing at
///    `t_keep - n + 1` (the survivor tail start).
/// 6. Call `compact` once at the end to fix all jump offsets.
/// 7. Repeat from step 1 until no merge fires (fixed-point).
///
/// ## Conservatism
///
/// Register renaming is NOT performed.  Only structurally identical instruction
/// sequences — same opcode, same register numbers, same constant indices — are
/// merged.  This is conservative but correct.
///
/// ## What is NOT merged
///
/// - Tails of length 1 (`return` alone is not worth a Jump overhead).
/// - Any tail containing an instruction with a jump-offset field.
/// - Any tail where a duplicate-side instruction is itself a jump target.
/// - Tails reached under different exception-handler stacks.
/// - Tails with different line or column metadata.
pub(in crate::optimizer) fn pass_cross_jump(
    mut insns: Vec<Insn>,
    locs: &mut SourceLocs,
    ctx: &mut BytecodeCtx,
) -> Vec<Insn> {
    if insns.len() < 4 || ctx.terminator_count(&insns) < 2 {
        return insns;
    }
    locs.debug_assert_aligned(insns.len());
    loop {
        let (next, changed) = pass_cross_jump_once(insns, locs, ctx);
        insns = next;
        if !changed {
            return insns;
        }
    }
}

/// Single-pass helper for [`pass_cross_jump`].  Finds the first mergeable tail
/// pair, applies the merge, and returns `(new_insns, true)`.  Returns
/// `(insns, false)` when no merge candidate exists (fixed-point reached).
fn pass_cross_jump_once(
    insns: Vec<Insn>,
    locs: &mut SourceLocs,
    ctx: &mut BytecodeCtx,
) -> (Vec<Insn>, bool) {
    const MIN_TAIL: usize = 2;

    let n = insns.len();
    if n < MIN_TAIL * 2 || ctx.terminator_count(&insns) < 2 {
        return (insns, false);
    }

    // Effective source line of each instruction: a 0 entry inherits the last
    // non-zero line above it (matching the VM's `cur_line` tracking).  Used to
    // compare the two terminators' lines before merging.
    let eff_line: Vec<u32> = if locs.linenos.is_empty() {
        Vec::new()
    } else {
        let mut running = 0u32;
        locs.linenos
            .iter()
            .map(|&ln| {
                if ln != 0 {
                    running = ln;
                }
                running
            })
            .collect()
    };

    // Step 1: collect block-terminator positions (returns and raises; `Jump`
    // carries a jump offset so it is always rejected at `step == 0`).
    let terminators: Vec<usize> = (0..n).filter(|&i| is_terminator(&insns[i])).collect();
    if terminators.len() < 2 {
        return (insns, false);
    }

    // Step 2: borrow cached jump targets and lazy exception-handler stacks from
    // `BytecodeCtx`.  A shared instruction PC can carry only one zero-cost
    // exception-table entry.  If the input already has conflicting stacks,
    // leave it untouched and let `build_exc_table` use its conservative
    // dynamic-stack fallback.
    let merge: Option<(usize, usize, i32)> = {
        let (is_jump_target, handler_stacks_opt) = ctx.jump_targets_and_handler_stacks(&insns);
        let Some(handler_stacks) = handler_stacks_opt else {
            return (insns, false);
        };

        let mut found = None;
        // Step 3: find a merge candidate.
        // Outer: surviving tail terminator t_keep (earlier in code).
        // Inner: duplicate tail terminator t_dup (later in code).
        'search: for &t_keep in &terminators {
            for &t_dup in &terminators {
                if t_dup <= t_keep {
                    continue; // must be strictly later
                }

                // Compare instructions backward from each terminator.
                // Stop when:
                //   (a) instructions differ,
                //   (b) instruction has a jump offset (offset meaning differs
                //       between the two blocks),
                //   (c) we hit a jump target (or entry PC 0) at step > 0
                //       (block boundary — extending past it would require
                //       merging predecessor flow).
                let mut tail_len = 0usize;
                for step in 0usize.. {
                    // Bounds check: the tail reached the start of one block; stop
                    // scanning but do NOT abort — tail_len already counts the
                    // matching instructions up to this point.
                    if step > t_keep || step > t_dup {
                        break;
                    }
                    let i_keep = t_keep - step;
                    let i_dup = t_dup - step;

                    // A jump target (or entry PC 0) at step > 0 means a block
                    // boundary here.  (step == 0 is always allowed: terminators
                    // can be targets.)
                    if step > 0 && (i_keep == 0 || is_jump_target[i_keep] || is_jump_target[i_dup])
                    {
                        break;
                    }

                    // Structural equality check (requires PartialEq on Insn).
                    if insns[i_keep] != insns[i_dup] {
                        break;
                    }

                    // Do not include instructions with jump offsets in the tail.
                    if insn_jump_off(&insns[i_keep]).is_some() {
                        break;
                    }

                    tail_len += 1;
                }

                if tail_len < MIN_TAIL {
                    continue;
                }

                let dup_start = t_dup - tail_len + 1;
                let keep_start = t_keep - tail_len + 1;

                // Guard: none of the *interior* duplicate-side tail indices
                // [dup_start .. t_dup) may be jump targets — removing those
                // instructions would orphan the incoming jump.  t_dup itself is
                // rewritten to Jump(keep_start), not removed, so it is safe for
                // t_dup to be a target (the jump threads straight to the survivor
                // tail on the next pass_thread_jumps invocation).
                if (dup_start..t_dup).any(|i| i == 0 || is_jump_target[i]) {
                    continue;
                }

                // Degenerate: identical starting positions.
                if keep_start == dup_start {
                    continue;
                }

                // A shared PC can only have one active zero-cost exception handler.
                // Require both instructions to be reachable and their complete
                // outer→inner handler stacks to match.  Comparing only the
                // innermost handler is insufficient: a re-raise can unwind to an
                // outer entry after the inner handler has been consumed.
                if (0..tail_len).any(|step| {
                    match (
                        &handler_stacks[t_keep - step],
                        &handler_stacks[t_dup - step],
                    ) {
                        (Some(keep_stack), Some(dup_stack)) => keep_stack != dup_stack,
                        _ => true,
                    }
                }) {
                    continue;
                }

                // Issue #2420 and PEP 657: the survivor copy can hold only one
                // source location.  Refuse a merge when any corresponding
                // instruction has a different effective line or direct caret span.
                if (0..tail_len).any(|step| {
                    let keep_i = t_keep - step;
                    let dup_i = t_dup - step;
                    (!eff_line.is_empty() && eff_line[keep_i] != eff_line[dup_i])
                        || locs.col_at(keep_i) != locs.col_at(dup_i)
                }) {
                    continue;
                }

                // Compute jump offset before committing the merge.
                let raw_offset = keep_start as i64 - t_dup as i64 - 1;
                if raw_offset < i32::MIN as i64 || raw_offset > i32::MAX as i64 {
                    continue; // offset overflow — skip (degenerate huge function)
                }

                found = Some((dup_start, t_dup, raw_offset as i32));
                break 'search;
            }
        }
        found
    };

    let Some((dup_start, t_dup, raw_offset)) = merge else {
        return (insns, false);
    };

    // Apply the merge.
    //
    // Mark [dup_start .. t_dup) as removed; replace the terminator at
    // t_dup with Jump(keep_start - t_dup - 1) so execution falls into
    // the survivor tail.  `compact_with_locs` rewrites all offsets and
    // compacts parallel source locations in lockstep.
    let mut keep = vec![true; n];
    for i in dup_start..t_dup {
        keep[i] = false;
    }
    let mut transformed = insns;
    transformed[t_dup] = Insn::Jump(raw_offset);
    locs.clear_col(t_dup);
    let out = compact_with_locs(transformed, locs, &keep);
    ctx.invalidate_cfg();
    (out, true)
}
